// SPDX-License-Identifier: AGPL-3.0-only
//! The files and folders the file operations of every window work on
//! (OPS-024, OPS-025). Two operations that would meet, as a copy into a
//! folder and a rename of that folder, never run at once, whichever
//! windows they were started in: the second is refused before it changes
//! anything. Two that write other names into one folder do not meet, as in
//! Windows Explorer ([`Uses`]).

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use gtk::gio;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use super::AppContext;

/// What an operation works on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Uses {
    /// The items it reads, moves, changes or makes, with all inside them.
    items: Vec<String>,
    /// The folders it writes new items into. Only the folder itself, and
    /// those around it, must stay where they are; what else is in it is
    /// free.
    into: Vec<String>,
}

impl Uses {
    /// The items at `uris`.
    pub(crate) fn items(uris: &[String]) -> Self {
        Self {
            items: uris.to_vec(),
            into: Vec::new(),
        }
    }

    /// Also new items in `folder`, whatever their names.
    pub(crate) fn into_folder(mut self, folder: &str) -> Self {
        self.into.push(folder.to_owned());
        self
    }

    /// Also the item `name` in `folder`, which is made or replaced there.
    pub(crate) fn making(mut self, folder: &str, name: impl AsRef<std::path::Path>) -> Self {
        self.items
            .push(gio::File::for_uri(folder).child(name).uri().to_string());
        self.into_folder(folder)
    }

    /// The items at `uris`, and those of the same names in `folder`, which
    /// they are copied or moved to.
    pub(crate) fn transfer(uris: &[String], folder: Option<&str>) -> Self {
        let uses = Self::items(uris);
        let Some(folder) = folder else {
            return uses;
        };
        let names = uris.iter().filter_map(|uri| gio::File::for_uri(uri).basename());
        names.fold(uses.into_folder(folder), |mut uses, name| {
            uses.items
                .push(gio::File::for_uri(folder).child(name).uri().to_string());
            uses
        })
    }
}

/// The places of one running operation ([`Uses`]).
#[derive(Debug, Default)]
struct Places {
    id: u64,
    items: HashSet<String>,
    /// Every folder around one of the items.
    around: HashSet<String>,
    /// The folders written into, and every folder around one.
    into: HashSet<String>,
}

impl Places {
    fn of(id: u64, uses: &Uses) -> Self {
        let mut places = Self {
            id,
            ..Self::default()
        };
        for uri in &uses.items {
            let mut addresses = with_folders_around(uri);
            places.items.extend(addresses.next());
            places.around.extend(addresses);
        }
        for folder in &uses.into {
            places.into.extend(with_folders_around(folder));
        }
        places
    }

    /// Whether an operation on `uses` would meet this one: at an item of
    /// both, inside one, or around one; at an item that is or holds a
    /// folder the other writes into, or that such a folder is inside. Two
    /// that only write into one folder do not meet.
    fn meet(&self, uses: &Uses) -> bool {
        let is_in_an_item = |uri: &String| with_folders_around(uri).any(|place| self.items.contains(&place));
        let holds_a_place = |uri: &String| {
            with_folders_around(uri)
                .next()
                .is_some_and(|item| self.around.contains(&item) || self.into.contains(&item))
        };
        uses.items
            .iter()
            .any(|item| is_in_an_item(item) || holds_a_place(item))
            || uses.into.iter().any(is_in_an_item)
    }
}

/// The places of the running operations of every window.
#[derive(Debug, Default)]
pub(super) struct Registry {
    running: RefCell<Vec<Places>>,
    last_id: Cell<u64>,
}

/// Keeps the places of one operation until it is dropped.
#[derive(Debug)]
pub(crate) struct BusyPlaces {
    registry: Rc<Registry>,
    id: u64,
}

impl Drop for BusyPlaces {
    fn drop(&mut self) {
        self.registry
            .running
            .borrow_mut()
            .retain(|places| places.id != self.id);
    }
}

/// The address of `uri` as GIO writes it, then that of each folder around
/// it, the innermost first.
fn with_folders_around(uri: &str) -> impl Iterator<Item = String> {
    std::iter::successors(Some(gio::File::for_uri(uri)), FileExt::parent).map(|file| file.uri().to_string())
}

impl Registry {
    /// Whether an operation on `uses` would meet a running one.
    fn overlaps(&self, uses: &Uses) -> bool {
        self.running.borrow().iter().any(|places| places.meet(uses))
    }
}

impl AppContext {
    /// Whether an operation of any window would meet one on `uses`.
    pub(crate) fn is_in_use(&self, uses: &Uses) -> bool {
        self.imp().busy_places.overlaps(uses)
    }

    /// Counts `uses` as in use until the result is dropped; `None` when an
    /// operation of any window would meet it.
    pub(crate) fn use_places(&self, uses: &Uses) -> Option<BusyPlaces> {
        let registry = &self.imp().busy_places;
        if registry.overlaps(uses) {
            return None;
        }
        let id = registry.last_id.get() + 1;
        registry.last_id.set(id);
        registry.running.borrow_mut().push(Places::of(id, uses));
        Some(BusyPlaces {
            registry: Rc::clone(registry),
            id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry_with(uses: &Uses) -> Rc<Registry> {
        let registry = Rc::new(Registry::default());
        registry.running.borrow_mut().push(Places::of(1, uses));
        registry
    }

    fn uris(uris: &[&str]) -> Vec<String> {
        uris.iter().map(|uri| (*uri).to_owned()).collect()
    }

    /// An item in use meets itself, what is inside it and the folders
    /// around it, however its address is written, and never its neighbours;
    /// it is free again once its operation ends.
    ///
    /// parity: OPS-025
    #[test]
    fn an_item_in_use_meets_what_is_inside_and_around_it() {
        let registry = registry_with(&Uses::items(&uris(&["file:///work/New%20folder"])));
        for met in [
            "file:///work/New%20folder",
            "file:///work/New%20folder/",
            "file:///work/New%20folder/a/b.txt",
            "file:///work",
            "file:///",
        ] {
            assert!(
                registry.overlaps(&Uses::items(&uris(&["file:///else", met]))),
                "{met}"
            );
        }
        for free in [
            "file:///work/New%20folder%202",
            "file:///work/New",
            "file:///else",
            "smb://studio-nas/work",
        ] {
            assert!(!registry.overlaps(&Uses::items(&uris(&[free]))), "{free}");
        }
        let into = |folder: &str| Uses::default().into_folder(folder);
        assert!(
            registry.overlaps(&into("file:///work/New%20folder/a")),
            "goes away"
        );
        assert!(!registry.overlaps(&into("file:///work")), "stays where it is");
        drop(BusyPlaces {
            registry: Rc::clone(&registry),
            id: 1,
        });
        assert!(!registry.overlaps(&Uses::items(&uris(&["file:///work"]))));
    }

    /// A folder that is written into keeps its place, and so do the folders
    /// around it and the names written there; anything else in it is free,
    /// as in Windows Explorer, also for a second copy into it.
    ///
    /// parity: OPS-025
    #[test]
    fn a_folder_written_into_leaves_its_other_items_free() {
        let copy = |names: &[&str], folder: &str| Uses::transfer(&uris(names), Some(folder));
        let registry = registry_with(&copy(
            &["file:///from/a.txt", "file:///from/Sub"],
            "file:///stick/In",
        ));
        for met in [
            "file:///stick/In",
            "file:///stick",
            "file:///stick/In/a.txt",
            "file:///stick/In/Sub/x",
            "file:///from",
            "file:///from/a.txt",
        ] {
            assert!(registry.overlaps(&Uses::items(&uris(&[met]))), "{met}");
        }
        for free in [
            "file:///stick/In/other.txt",
            "file:///stick/b",
            "file:///from/b.txt",
        ] {
            assert!(!registry.overlaps(&Uses::items(&uris(&[free]))), "{free}");
        }
        for free in [
            copy(&["file:///else/b.txt"], "file:///stick/In"),
            copy(&["file:///else/b.txt"], "file:///stick"),
            copy(&["file:///else/b.txt"], "file:///stick/In/Deep"),
            copy(&["file:///stick/In/other.txt"], "file:///from"),
        ] {
            assert!(!registry.overlaps(&free), "{free:?}");
        }
        for met in [
            copy(&["file:///else/a.txt"], "file:///stick/In"),
            copy(&["file:///else/Sub"], "file:///stick/In"),
            copy(&["file:///else/b.txt"], "file:///stick/In/Sub"),
            copy(&["file:///stick/In"], "file:///else"),
            copy(&["file:///else/In"], "file:///stick"),
            Uses::default().making("file:///stick/In", "a.txt"),
        ] {
            assert!(registry.overlaps(&met), "{met:?}");
        }
    }
}
