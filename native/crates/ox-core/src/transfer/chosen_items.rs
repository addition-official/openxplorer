// SPDX-License-Identifier: AGPL-3.0-only
//! The very items the user chose to delete.
//!
//! A deletion names its items by where they are. Between the choice and the
//! deletion a question may stand open for long, and many items go one after
//! the other. Meanwhile another program can put another item there: it saves
//! a new version by renaming it over the old one, replaces a folder, or makes
//! a link above lead elsewhere. That item was never asked about, so only the
//! ones noted here are deleted (XFER-015).
//!
//! Undo goes further with an item that may have changed since its step
//! (OPS-030). It shows the item and asks, and Yes covers exactly what was
//! there then ([`ShownItems`]): whichever file that is, with the size and
//! dates it had, and a folder with everything inside it. Changed or replaced
//! once more, it stays until the user agrees again.
//!
//! Delete's own question goes as far ([`ShownItems::in_a_question`]), as it
//! leaves the folder window usable: anything can happen before the answer.
//! It opens before a large folder is read to its end, so what changed after
//! it opened is told by its date. A file on a share is compared with what its
//! folder's listing said, which costs no question to the server.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use super::error::TransferError;
use super::item_mark::{keeps_inodes, ItemMark, NamedPlace};
use super::node::{Node, NodeKind};
use crate::entry::Entry;
use crate::item_state::{look_at, Apart, Look, Reach, Reading};

/// What tells each chosen local item apart from another one there later, by
/// its address. An item on a server is not here, as each would have to be
/// asked about, and neither is one that could not be read.
///
/// Clones share what the user agrees to, also while an operation runs.
#[derive(Debug, Clone, Default)]
pub struct ChosenItems {
    marks: HashMap<String, ItemMark>,
    agreed: Arc<Mutex<Agreed>>,
}

/// What the user agreed to.
#[derive(Debug, Default)]
struct Agreed {
    /// Each item as it was shown; `None` for one that could not be read,
    /// which is as safe as one nobody was asked about.
    items: HashMap<String, Option<ShownItem>>,
    /// Those found to be others, which the user is asked about again.
    outdated: HashSet<String>,
    /// Items that go as they are part of a step, as they were when the user
    /// heard of them: one that changed since is asked about.
    expected: HashMap<String, ShownItem>,
    /// The items that go without a question, whichever version of them is at
    /// their place.
    alike: HashMap<String, NamedPlace>,
}

/// What is read of an item a question shows. Which file it is, [`ItemMark`]
/// tells, as not every drive keeps its numbers.
const SHOWN: Reading = Reading {
    attributes: "standard::name,standard::type,standard::size,standard::symlink-target,\
                 time::modified,time::modified-nsec,time::changed,time::changed-nsec,unix::nlink",
    refused_targets: None,
    max_items: 20_000,
};

/// [`SHOWN`] for files with more names (hard links): when one of those goes,
/// the system notes a change of the others.
const SHOWN_LINKED: Reading = Reading {
    attributes: "standard::name,standard::type,standard::size,standard::symlink-target,\
                 time::modified,time::modified-nsec",
    ..SHOWN
};

/// How long the items of a question are read at most, those inside its
/// folders included.
const READING_LIMIT: Duration = Duration::from_secs(10);

/// How far behind the clock the system's date of a change may be.
const CLOCK_STEP: Duration = Duration::from_millis(20);

/// When a question opened, once it did.
pub type Opened = Arc<OnceLock<SystemTime>>;

/// What a question shows of an item, or what the listing it was chosen in
/// showed.
#[derive(Debug, Clone)]
pub struct AskedItem {
    /// The item's URI.
    pub uri: String,
    /// The item as it was listed or read, when it was.
    pub listed: Option<Entry>,
}

/// An item as a question showed it.
#[derive(Debug, Clone)]
struct ShownItem {
    /// Which item it is; `None` for one on a share that `state` alone tells.
    mark: Option<ItemMark>,
    state: State,
    /// What was shown with it.
    apart: Arc<Apart>,
}

/// What an item, or all in it, was like.
#[derive(Debug, Clone)]
enum State {
    /// The digest of the item, only of itself or with everything inside it.
    Digest {
        digest: [u8; 32],
        is_shallow: bool,
        is_linked: bool,
    },
    /// What a listing said of it.
    Listed(ItemMark),
    /// Only which item it is counts: it cannot be read, or is being emptied.
    Unknown,
    /// It changed after the question had opened, or nobody could say what it
    /// was then, so it is never the one shown.
    Outdated,
}

impl State {
    /// The state of the item at `node` as far as `reach` goes, and when that
    /// was changed last.
    fn now(node: &dyn Node, reach: &Reach) -> Option<(Self, Option<(u64, u32)>)> {
        let file = gio::File::for_uri(&node.uri());
        let Look {
            mut digest,
            has_hard_links,
            changed,
        } = look_at(&file, &SHOWN, reach)?;
        if has_hard_links {
            digest = look_at(&file, &SHOWN_LINKED, reach)?.digest;
        }
        let state = Self::Digest {
            digest,
            is_shallow: reach.is_shallow,
            is_linked: has_hard_links,
        };
        Some((state, changed))
    }

    /// Whether the item at `node` is like this now.
    fn is_at(&self, node: &dyn Node, apart: &Arc<Apart>) -> bool {
        match self {
            Self::Digest {
                digest,
                is_shallow,
                is_linked,
            } => {
                let reach = Reach {
                    is_shallow: *is_shallow,
                    until: None,
                    apart: Arc::clone(apart),
                };
                let reading = if *is_linked { &SHOWN_LINKED } else { &SHOWN };
                look_at(&gio::File::for_uri(&node.uri()), reading, &reach)
                    .is_some_and(|look| look.digest == *digest)
            }
            Self::Listed(mark) => mark.is_like(node, apart.is_holding(&node.uri())),
            Self::Unknown => true,
            Self::Outdated => false,
        }
    }
}

impl ShownItem {
    fn now(node: &dyn Node, apart: &Arc<Apart>) -> Option<Self> {
        let whole = Reach {
            apart: Arc::clone(apart),
            ..Reach::default()
        };
        let itself = Reach {
            is_shallow: true,
            ..whole.clone()
        };
        let mark = Some(ItemMark::of(node)?);
        let state = State::now(node, &whole).or_else(|| State::now(node, &itself));
        Some(Self {
            mark,
            state: state.map_or(State::Unknown, |(state, _)| state),
            apart: Arc::clone(apart),
        })
    }

    /// The item at `node`, which `listed` describes, for a question that
    /// opens meanwhile, at `opened`.
    fn in_a_question(
        node: &dyn Node,
        listed: Option<&Entry>,
        apart: &Arc<Apart>,
        opened: &OnceLock<SystemTime>,
        until: Instant,
    ) -> Self {
        let item = |mark, state| Self {
            mark,
            state,
            apart: Arc::clone(apart),
        };
        let is_local = node.uri().starts_with("file:");
        let mark = ItemMark::of_local(node);
        if is_local && mark.is_none() {
            return item(None, State::Outdated);
        }
        let listed = (!is_local).then(|| listed.and_then(ItemMark::listed)).flatten();
        let listed = listed.filter(|mark| mark.kind() != NodeKind::Directory || Instant::now() > until);
        if let Some(listed) = listed {
            return item(None, State::Listed(listed));
        }
        let whole = Reach {
            is_shallow: false,
            until: Some(until),
            apart: Arc::clone(apart),
        };
        let itself = Reach {
            is_shallow: true,
            until: None,
            apart: Arc::clone(apart),
        };
        let Some(itself) = State::now(node, &itself) else {
            return item(mark, State::Outdated);
        };
        let (state, changed) = State::now(node, &whole).unwrap_or(itself);
        // What it was when the question opened is not known for one read, or
        // changed, only after that. Only this computer's drives go by its
        // clock.
        let has_changed = mark.is_some()
            && opened.get().is_some_and(|opened| {
                let at =
                    changed.map(|(seconds, nanos)| SystemTime::UNIX_EPOCH + Duration::new(seconds, nanos));
                at.is_some_and(|at| at + CLOCK_STEP >= *opened) && goes_by_this_clock(node)
            });
        item(mark, if has_changed { State::Outdated } else { state })
    }

    /// Whether the item at `node` is this one, as it was.
    fn is_at(&self, node: &dyn Node) -> bool {
        self.is_the_item_at(node) && self.state.is_at(node, &self.apart)
    }

    /// Whether the item at `node` is this one, whatever it is like.
    fn is_the_item_at(&self, node: &dyn Node) -> bool {
        self.mark.as_ref().is_none_or(|mark| mark.is_at(node))
    }
}

/// Whether the local item at `node` is on a drive of this computer.
fn goes_by_this_clock(node: &dyn Node) -> bool {
    let folder = node.parent().and_then(|folder| folder.walks_by_path());
    folder.is_some_and(|folder| keeps_inodes(&folder) == Some(true))
}

/// Items as they are right before a question shows them, by address, to be
/// agreed to with [`ChosenItems::agree`].
#[derive(Debug, Default)]
pub struct ShownItems(Vec<(String, Option<ShownItem>)>);

impl ShownItems {
    /// `items`, each with the address it is deleted by, as they are now.
    pub(crate) fn noting(items: impl Iterator<Item = (String, Box<dyn Node>)>) -> Self {
        let items: Vec<_> = items.collect();
        let apart = Arc::new(Apart::of(items.iter().map(|(uri, _)| uri.as_str())));
        let note = |(uri, node): (String, Box<dyn Node>)| (uri, ShownItem::now(node.as_ref(), &apart));
        Self(items.into_iter().map(note).collect())
    }

    /// `items`, each with the address it is deleted by and what was listed of
    /// it, as they are when a question about them opens, at `opened`. The
    /// question need not wait for this.
    pub(crate) fn in_a_question(
        items: Vec<(String, Box<dyn Node>, Option<Entry>)>,
        opened: &OnceLock<SystemTime>,
    ) -> Self {
        let apart = Arc::new(Apart::of(items.iter().map(|(uri, ..)| uri.as_str())));
        let until = Instant::now() + READING_LIMIT;
        let note = |(uri, node, listed): (String, Box<dyn Node>, Option<Entry>)| {
            let shown = ShownItem::in_a_question(node.as_ref(), listed.as_ref(), &apart, opened, until);
            (uri, Some(shown))
        };
        Self(items.into_iter().map(note).collect())
    }
}

/// What is at the address of an item the user agreed to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgreedItem {
    /// The item that was shown.
    Same,
    /// Nothing.
    Gone,
    /// Another one, or the same one changed.
    Another,
}

impl ChosenItems {
    /// Notes `items`, each with the address it is deleted by, as they are now.
    pub(crate) fn noting(items: impl Iterator<Item = (String, Box<dyn Node>)>) -> Self {
        let mark = |(uri, node): (String, Box<dyn Node>)| Some((uri, ItemMark::of_local(node.as_ref())?));
        Self {
            marks: items.filter_map(mark).collect(),
            agreed: Arc::default(),
        }
    }

    fn agreed(&self) -> MutexGuard<'_, Agreed> {
        self.agreed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes that the user agreed that the items `shown` go.
    pub fn agree(&self, shown: ShownItems) {
        let mut agreed = self.agreed();
        for (uri, item) in shown.0 {
            agreed.outdated.remove(&uri);
            agreed.items.insert(uri, item);
        }
    }

    /// Has the items `heard_of` was agreed about go only as they were then.
    /// Which item each is, is told as before: this agrees to no other one.
    pub fn expect_unchanged(&self, heard_of: &Self) {
        let items = heard_of.agreed().items.clone();
        let items = items.into_iter().filter_map(|(uri, item)| Some((uri, item?)));
        self.agreed().expected.extend(items);
    }

    /// Whether the item at `uri` is not as [`Self::expect_unchanged`] has it.
    fn has_changed(&self, uri: &str, node: &dyn Node) -> bool {
        let expected = self.agreed().expected.get(uri).cloned();
        let has_changed = expected.is_some_and(|item| !item.is_at(node));
        if has_changed {
            self.agreed().outdated.insert(uri.to_owned());
        }
        has_changed
    }

    /// Lets whatever is at `place` go in place of the item at `uri`, while it
    /// is of the same kind: the user does not want to be asked.
    pub(crate) fn take_alike(&self, uri: String, place: NamedPlace) {
        self.agreed().alike.insert(uri, place);
    }

    /// Whether what is at `node` may go in place of the item at `uri`; `None`
    /// when only the item itself may.
    fn has_alike(&self, uri: &str, node: &dyn Node) -> Option<bool> {
        let place = self.agreed().alike.get(uri).cloned()?;
        Some(place.has_alike(node))
    }

    /// Whether the operation left the item at `uri` alone, since it is not
    /// as the user agreed to any more, so that they are asked again. Says so
    /// once.
    pub fn take_outdated(&self, uri: &str) -> bool {
        self.agreed().outdated.remove(uri)
    }

    /// Whether the operation left the item at `uri` alone, as
    /// [`Self::take_outdated`] says, which still says so afterwards.
    pub fn is_left_alone(&self, uri: &str) -> bool {
        self.agreed().outdated.contains(uri)
    }

    /// Notes that the app deleted the item at `uri`.
    pub(super) fn went(&self, uri: &str) {
        let agreed = self.agreed();
        let shown = agreed.items.get(uri).and_then(Option::as_ref);
        for shown in shown.into_iter().chain(agreed.expected.get(uri)) {
            shown.apart.went(uri);
        }
    }

    /// Whether the user has yet to agree that the item at `node` goes.
    pub(crate) fn needs_a_question(&self, uri: &str, node: &dyn Node) -> bool {
        let is_agreed = self.agreed().items.contains_key(uri);
        !is_agreed || self.compare(uri, node, ShownItem::is_at) == Some(AgreedItem::Another)
    }

    /// Whether the item at `node` is the one the user agreed to at `uri`,
    /// whatever changed inside it, or one that may go without a question;
    /// `None` when neither is known.
    /// [`Self::is_another`] compares the rest right before the item goes.
    pub(crate) fn agreed_item(&self, uri: &str, node: &dyn Node) -> Option<AgreedItem> {
        self.compare(uri, node, ShownItem::is_the_item_at)
            .or_else(|| (self.has_alike(uri, node)?).then_some(AgreedItem::Same))
    }

    fn compare(
        &self,
        uri: &str,
        node: &dyn Node,
        is_at: impl Fn(&ShownItem, &dyn Node) -> bool,
    ) -> Option<AgreedItem> {
        let shown = self.agreed().items.get(uri).cloned()??;
        if is_at(&shown, node) {
            return Some(AgreedItem::Same);
        }
        if node.info(None).is_err_and(|error| error.is_not_found()) {
            return Some(AgreedItem::Gone);
        }
        self.agreed().outdated.insert(uri.to_owned());
        Some(AgreedItem::Another)
    }

    /// Notes that the folder at `uri` is being emptied: from now on what is
    /// inside it no longer tells whether another program changed it.
    pub(super) fn is_emptied(&self, uri: &str) {
        let mut agreed = self.agreed();
        if let Some(Some(shown)) = agreed.items.get_mut(uri) {
            shown.state = State::Unknown;
        }
        if let Some(expected) = agreed.expected.get_mut(uri) {
            expected.state = State::Unknown;
        }
    }

    /// Whether another item than the one chosen at `uri` is at `node` now.
    pub(super) fn is_another(&self, uri: &str, node: &dyn Node) -> bool {
        match self.compare(uri, node, ShownItem::is_at) {
            Some(agreed) => agreed == AgreedItem::Another,
            None => match self.has_alike(uri, node) {
                Some(is_alike) => !is_alike,
                None => {
                    self.marks.get(uri).is_some_and(|mark| !mark.is_at(node)) || self.has_changed(uri, node)
                }
            },
        }
    }
}

/// The refusal to delete an item that is not the one the user chose.
pub(crate) fn not_the_chosen_item(name: &str) -> TransferError {
    TransferError::failed(crate::i18n::format_message(
        "“{name}” was not deleted, because another item has taken its place since you chose it.",
        &[("name", name)],
    ))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::gio_node::GioNode;
    use crate::location::file_uri;

    /// Yes covers an item as it was shown: a file by what is in it, a folder
    /// by all inside it, and neither one that takes its place. What a folder
    /// still holds no longer counts once it is being emptied.
    ///
    /// parity: OPS-029, OPS-030
    #[test]
    fn an_agreed_item_is_the_one_that_was_shown() {
        let temp = tempfile::tempdir().unwrap();
        let place = |name: &str| temp.path().join(name);
        fs::create_dir_all(place("album/2026")).unwrap();
        for name in ["note.txt", "album/2026/one.txt"] {
            fs::write(place(name), "one").unwrap();
        }
        let node = |name: &str| GioNode::new(&file_uri(&place(name)));
        let chosen = ChosenItems::default();
        let agree = |name: &str| {
            let shown: (String, Box<dyn Node>) = (name.to_owned(), Box::new(node(name)));
            chosen.agree(ShownItems::noting(std::iter::once(shown)));
        };
        let is_another = |name: &str| chosen.is_another(name, &node(name));

        for (name, inside) in [("note.txt", "note.txt"), ("album", "album/2026/one.txt")] {
            assert!(chosen.needs_a_question(name, &node(name)), "{name}: not asked");
            assert_eq!(chosen.agreed_item(name, &node(name)), None);
            agree(name);
            assert!(!is_another(name) && !chosen.take_outdated(name), "{name}");

            // Of the same size, so only its date tells, which some systems
            // keep in steps of some milliseconds.
            std::thread::sleep(std::time::Duration::from_millis(30));
            fs::write(place(inside), "two").unwrap();
            assert!(is_another(name), "{name}: changed");
            assert_eq!(chosen.agreed_item(name, &node(name)), Some(AgreedItem::Same));
            assert!(chosen.take_outdated(name) && !chosen.take_outdated(name));
            assert!(chosen.needs_a_question(name, &node(name)));
            agree(name);
            assert!(!is_another(name), "{name}: agreed again");
        }

        fs::remove_file(place("album/2026/one.txt")).unwrap();
        chosen.is_emptied("album");
        assert!(!is_another("album"), "the app takes away what is inside");
        fs::rename(place("album"), place("moved")).unwrap();
        fs::create_dir(place("album")).unwrap();
        assert_eq!(
            chosen.agreed_item("album", &node("album")),
            Some(AgreedItem::Another)
        );
        fs::remove_dir(place("album")).unwrap();
        assert_eq!(
            chosen.agreed_item("album", &node("album")),
            Some(AgreedItem::Gone)
        );
    }

    fn asked(places: &[&std::path::Path]) -> Vec<(String, Box<dyn Node>, Option<Entry>)> {
        let asked = |place: &&std::path::Path| {
            let node: Box<dyn Node> = Box::new(GioNode::new(&file_uri(place)));
            (file_uri(place), node, None)
        };
        places.iter().map(asked).collect()
    }

    fn agreed_in_a_question(places: &[&std::path::Path], opened: Option<SystemTime>) -> ChosenItems {
        let cell = OnceLock::new();
        if let Some(opened) = opened {
            cell.set(opened).unwrap();
        }
        let chosen = ChosenItems::default();
        chosen.agree(ShownItems::in_a_question(asked(places), &cell));
        chosen
    }

    fn is_another(chosen: &ChosenItems, place: &std::path::Path) -> bool {
        let uri = file_uri(place);
        chosen.is_another(&uri, &GioNode::new(&uri))
    }

    /// A question may open before its items are read. One that changed after
    /// it opened is not the one it showed, although nothing else tells; one
    /// changed before that is.
    ///
    /// parity: OPS-016
    #[test]
    fn what_changed_after_the_question_opened_is_never_agreed_to() {
        let temp = tempfile::tempdir().unwrap();
        let (file, folder) = (temp.path().join("note.txt"), temp.path().join("album"));
        fs::create_dir_all(folder.join("2026")).unwrap();
        fs::write(&file, "one").unwrap();
        std::thread::sleep(Duration::from_millis(60));
        let opened = SystemTime::now();
        let both = [file.as_path(), folder.as_path()];
        let chosen = agreed_in_a_question(&both, Some(opened));
        assert!(!is_another(&chosen, &file) && !is_another(&chosen, &folder));

        std::thread::sleep(Duration::from_millis(60));
        fs::write(&file, "two").unwrap();
        fs::write(folder.join("2026/new.txt"), "new").unwrap();
        let chosen = agreed_in_a_question(&both, Some(opened));
        for place in both {
            assert!(is_another(&chosen, place), "{}", place.display());
            assert!(chosen.is_left_alone(&file_uri(place)));
        }
        let chosen = agreed_in_a_question(&both, None);
        assert!(!is_another(&chosen, &file) && !is_another(&chosen, &folder));
    }

    /// An item that only has to stay as it was heard of is left alone once it
    /// changed, until the user agrees to it; which item it is, that agrees to
    /// nothing.
    ///
    /// parity: OPS-030
    #[test]
    fn an_expected_item_goes_only_unchanged() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("note.txt");
        fs::write(&file, "one").unwrap();
        let heard_of = agreed_in_a_question(&[&file], None);
        let (chosen, uri) = (ChosenItems::default(), file_uri(&file));
        chosen.expect_unchanged(&heard_of);
        assert!(!is_another(&chosen, &file));
        assert_eq!(chosen.agreed_item(&uri, &GioNode::new(&uri)), None);
        std::thread::sleep(Duration::from_millis(30));
        fs::write(&file, "two").unwrap();
        assert!(is_another(&chosen, &file) && chosen.take_outdated(&uri));
        chosen.agree(ShownItems::in_a_question(asked(&[&file]), &OnceLock::new()));
        assert!(!is_another(&chosen, &file));
    }

    /// What cannot be read as a question opens is never agreed to, whatever
    /// is there later.
    ///
    /// parity: OPS-016
    #[test]
    fn an_item_that_was_not_there_is_never_agreed_to() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("note.txt");
        let chosen = agreed_in_a_question(&[&file], None);
        assert!(
            !is_another(&chosen, &file),
            "gone, which the deletion says itself"
        );
        fs::write(&file, "new").unwrap();
        assert!(is_another(&chosen, &file));
    }

    /// Two names of one file, and a folder with an item inside it that was
    /// chosen too: what the app deletes first does not change the others. An
    /// item that comes back at the place of one that went does.
    ///
    /// parity: OPS-016
    #[test]
    fn items_that_go_first_do_not_change_the_others() {
        let temp = tempfile::tempdir().unwrap();
        let place = |name: &str| temp.path().join(name);
        fs::create_dir_all(place("album/2026")).unwrap();
        fs::write(place("one"), "one").unwrap();
        fs::hard_link(place("one"), place("two")).unwrap();
        fs::write(place("album/2026/in.txt"), "in").unwrap();
        fs::write(place("album/stays.txt"), "stays").unwrap();
        let (one, two, album, inside) = (
            place("one"),
            place("two"),
            place("album"),
            place("album/2026/in.txt"),
        );
        let chosen = agreed_in_a_question(&[&one, &two, &inside, &album], None);
        let goes = |place: &std::path::Path| {
            assert!(!is_another(&chosen, place), "{}", place.display());
            fs::remove_file(place).unwrap();
            chosen.went(&file_uri(place));
        };
        goes(&one);
        goes(&inside);
        assert!(!is_another(&chosen, &two) && !is_another(&chosen, &album));
        fs::write(&inside, "in").unwrap();
        assert!(is_another(&chosen, &album), "another one inside it");
        fs::remove_file(&inside).unwrap();
        assert!(!is_another(&chosen, &album));
        fs::write(place("album/more.txt"), "more").unwrap();
        assert!(is_another(&chosen, &album), "one more inside it");
        fs::write(&two, "written into").unwrap();
        assert!(is_another(&chosen, &two));
    }

    /// A file on a share is compared with what its folder's listing said of
    /// it: its kind, size and date, or without the date where there is none.
    ///
    /// parity: OPS-016
    #[test]
    fn a_listed_file_is_the_one_of_its_size_and_date() {
        use gio::prelude::FileExt;

        use crate::entry::EntryKind;

        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("note.txt");
        fs::write(&file, "one").unwrap();
        let node = GioNode::new(&file_uri(&file));
        let gio_file = gio::File::for_uri(&file_uri(&file));
        let flags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
        let info = gio_file.query_info(crate::entry::ATTRIBUTES, flags, gio::Cancellable::NONE);
        let mut entry = crate::entry::entry_from_info(&gio_file, &info.unwrap());
        assert_eq!(entry.kind, EntryKind::File);
        let is_like = |entry: &Entry| ItemMark::listed(entry).unwrap().is_like(&node, false);
        assert!(is_like(&entry));
        entry.size = Some(4);
        assert!(!is_like(&entry), "another size");
        entry.size = Some(3);
        entry.modified = entry.modified.map(|date| date - 60);
        assert!(!is_like(&entry), "another date");
        entry.modified = None;
        assert!(!is_like(&entry), "a date it had not");
        entry.is_symlink = true;
        assert!(
            ItemMark::listed(&entry).is_none(),
            "the listing tells where it leads"
        );
    }
}
