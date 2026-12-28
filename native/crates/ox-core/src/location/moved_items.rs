// SPDX-License-Identifier: AGPL-3.0-only
//! Where the items of one operation went: what holds the address of an
//! item, or of something inside it, learns the new address from here when
//! the app renames or moves items, or an Undo or Redo does.

use std::collections::HashMap;

use super::{normalise, without_user};

/// Items that were renamed or moved, each from where it was to where it is
/// now, in canonical form.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MovedItems(HashMap<String, String>);

impl MovedItems {
    /// The items of `moved`, each from where it was to where it is. Those
    /// that stayed, or have no canonical address, are left out.
    pub fn new(moved: &[(String, String)]) -> Self {
        let places = moved.iter().filter_map(|(from, to)| {
            let (from, to) = (normalise(from).ok()?, normalise(to).ok()?);
            (from != to).then_some((from, to))
        });
        Self(places.collect())
    }

    /// Whether no item moved.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The same moves with no account names in the addresses, as the
    /// settings hold them (SAFE-010).
    #[must_use]
    pub fn without_users(&self) -> Self {
        let places = self.0.iter();
        Self(
            places
                .map(|(from, to)| (without_user(from), without_user(to)))
                .collect(),
        )
    }

    /// Where `uri`, a canonical address, is now, when it is a moved item
    /// or is inside one: the nearest moved folder above it says so. `None`
    /// when it stayed. Nothing is read from disk.
    pub fn follow(&self, uri: &str) -> Option<String> {
        let uri = uri.trim_end_matches('/');
        let mut end = uri.len();
        loop {
            if let Some(to) = self.0.get(&uri[..end]) {
                return Some(format!("{}{}", to.trim_end_matches('/'), &uri[end..]));
            }
            end = uri[..end].rfind('/')?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moved(pairs: &[(&str, &str)]) -> MovedItems {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(from, to)| ((*from).to_owned(), (*to).to_owned()))
            .collect();
        MovedItems::new(&pairs)
    }

    #[test]
    fn an_item_and_what_is_inside_it_are_followed_and_nothing_else_is() {
        let items = moved(&[
            ("file:///a/Work", "file:///b/Job"),
            ("file:///a/Work/Old", "file:///a/Archive"),
            ("file:///a/Same", "file:///a/Same"),
        ]);
        let follow = |uri: &str| items.follow(uri);
        assert_eq!(follow("file:///a/Work").as_deref(), Some("file:///b/Job"));
        assert_eq!(follow("file:///a/Work/x/y").as_deref(), Some("file:///b/Job/x/y"));
        assert_eq!(
            follow("file:///a/Work/Old/z").as_deref(),
            Some("file:///a/Archive/z"),
            "the nearest moved folder"
        );
        for stayed in ["file:///a/Workshop", "file:///a", "file:///a/Same/x", "file:///"] {
            assert_eq!(follow(stayed), None, "{stayed}");
        }
        assert!(moved(&[("file:///a", "file:///a")]).is_empty());
    }

    #[test]
    fn two_items_that_swapped_names_are_told_apart() {
        let items = moved(&[("file:///a/1", "file:///a/2"), ("file:///a/2", "file:///a/1")]);
        assert_eq!(items.follow("file:///a/1/x").as_deref(), Some("file:///a/2/x"));
        assert_eq!(items.follow("file:///a/2/x").as_deref(), Some("file:///a/1/x"));
    }

    #[test]
    fn account_names_are_left_out_for_the_settings() {
        let items = moved(&[("sftp://demo@build/srv/a", "sftp://demo@build/srv/b")]);
        assert_eq!(items.follow("sftp://build/srv/a"), None);
        assert_eq!(
            items.without_users().follow("sftp://build/srv/a").as_deref(),
            Some("sftp://build/srv/b")
        );
    }
}
