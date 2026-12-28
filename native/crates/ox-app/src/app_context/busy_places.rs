// SPDX-License-Identifier: AGPL-3.0-only
//! The files and folders the file operations of every window work on
//! (OPS-024, OPS-025). Two operations that would meet, as a copy into a
//! folder and a rename of that folder, never run at once, whichever
//! windows they were started in: the second is refused before it changes
//! anything.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use gtk::gio;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use super::AppContext;

/// The places of one running operation.
#[derive(Debug)]
struct Places {
    id: u64,
    /// The places themselves.
    used: HashSet<String>,
    /// Every folder around one of them.
    around: HashSet<String>,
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

impl BusyPlaces {
    /// Whether one of this operation's own places is the item at `uri` or
    /// a folder it is in.
    pub(crate) fn holds(&self, uri: &str) -> bool {
        let running = self.registry.running.borrow();
        running
            .iter()
            .filter(|places| places.id == self.id)
            .any(|places| with_folders_around(uri).any(|place| places.used.contains(&place)))
    }
}

/// The address of `uri` as GIO writes it, then that of each folder around
/// it, the innermost first.
fn with_folders_around(uri: &str) -> impl Iterator<Item = String> {
    std::iter::successors(Some(gio::File::for_uri(uri)), FileExt::parent).map(|file| file.uri().to_string())
}

impl Registry {
    /// Whether one of `uris` is a place in use, is inside one, or holds one.
    fn overlaps(&self, uris: &[String]) -> bool {
        let running = self.running.borrow();
        if running.is_empty() {
            return false;
        }
        uris.iter().any(|uri| {
            with_folders_around(uri).enumerate().any(|(level, place)| {
                running
                    .iter()
                    .any(|other| other.used.contains(&place) || (level == 0 && other.around.contains(&place)))
            })
        })
    }
}

impl AppContext {
    /// Whether an operation of any window works on one of `uris`, on
    /// something inside it, or on a folder it is in.
    pub(crate) fn is_in_use(&self, uris: &[String]) -> bool {
        self.imp().busy_places.overlaps(uris)
    }

    /// Counts `uris` as in use until the result is dropped; `None` when an
    /// operation of any window uses one of them already.
    pub(crate) fn use_places(&self, uris: &[String]) -> Option<BusyPlaces> {
        let registry = &self.imp().busy_places;
        if registry.overlaps(uris) {
            return None;
        }
        let id = registry.last_id.get() + 1;
        registry.last_id.set(id);
        let mut places = Places {
            id,
            used: HashSet::new(),
            around: HashSet::new(),
        };
        for uri in uris {
            let mut addresses = with_folders_around(uri);
            places.used.extend(addresses.next());
            places.around.extend(addresses);
        }
        registry.running.borrow_mut().push(places);
        Some(BusyPlaces {
            registry: Rc::clone(registry),
            id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A place meets itself, what is inside it and the folders around it,
    /// however its address is written, and never its neighbours; it is free
    /// again once its operation ends.
    ///
    /// parity: OPS-025
    #[test]
    fn a_place_in_use_meets_what_is_inside_and_around_it() {
        let registry = Rc::new(Registry::default());
        let uris = |uris: &[&str]| uris.iter().map(|uri| (*uri).to_owned()).collect::<Vec<_>>();
        let mut around = with_folders_around("file:///work/New%20folder");
        let used = HashSet::from([around.next().expect("the place")]);
        registry.running.borrow_mut().push(Places {
            id: 1,
            used,
            around: around.collect(),
        });
        for met in [
            "file:///work/New%20folder",
            "file:///work/New%20folder/",
            "file:///work/New%20folder/a/b.txt",
            "file:///work",
            "file:///",
        ] {
            assert!(registry.overlaps(&uris(&["file:///else", met])), "{met}");
        }
        for free in [
            "file:///work/New%20folder%202",
            "file:///work/New",
            "file:///else",
            "smb://studio-nas/work",
        ] {
            assert!(!registry.overlaps(&uris(&[free])), "{free}");
        }
        drop(BusyPlaces {
            registry: Rc::clone(&registry),
            id: 1,
        });
        assert!(!registry.overlaps(&uris(&["file:///work"])));
    }
}
