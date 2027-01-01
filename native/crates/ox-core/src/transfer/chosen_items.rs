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

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::error::TransferError;
use super::item_mark::{ItemMark, NamedPlace};
use super::node::Node;
use crate::item_state::{state_of, Reading};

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
                 time::modified,time::modified-nsec,time::changed,time::changed-nsec",
    max_items: 20_000,
};

/// An item as a question showed it.
#[derive(Debug, Clone)]
struct ShownItem {
    mark: ItemMark,
    /// `None` when it holds too much to look at, or something that cannot be
    /// read: only the item itself is compared then.
    state: Option<[u8; 32]>,
}

impl ShownItem {
    fn now(node: &dyn Node) -> Option<Self> {
        Some(Self {
            mark: ItemMark::of(node)?,
            state: state_now(node),
        })
    }

    /// Whether the item at `node` is this one, as it was.
    fn is_at(&self, node: &dyn Node) -> bool {
        self.mark.is_at(node) && (self.state.is_none() || state_now(node) == self.state)
    }
}

fn state_now(node: &dyn Node) -> Option<[u8; 32]> {
    state_of(&gio::File::for_uri(&node.uri()), &SHOWN)
}

/// Items as they are right before a question shows them, by address, to be
/// agreed to with [`ChosenItems::agree`].
#[derive(Debug, Default)]
pub struct ShownItems(Vec<(String, Option<ShownItem>)>);

impl ShownItems {
    /// `items`, each with the address it is deleted by, as they are now.
    pub(crate) fn noting(items: impl Iterator<Item = (String, Box<dyn Node>)>) -> Self {
        let note = |(uri, node): (String, Box<dyn Node>)| (uri, ShownItem::now(node.as_ref()));
        Self(items.map(note).collect())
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

    /// Has the items `heard_of` go only as they were then. Which item each is,
    /// is told as before: this agrees to no other one.
    pub fn expect_unchanged(&self, heard_of: ShownItems) {
        let items = heard_of.0.into_iter();
        let items = items.filter_map(|(uri, item)| Some((uri, item?)));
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
        self.compare(uri, node, |shown, node| shown.mark.is_at(node))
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
            shown.state = None;
        }
        if let Some(expected) = agreed.expected.get_mut(uri) {
            expected.state = None;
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
}
