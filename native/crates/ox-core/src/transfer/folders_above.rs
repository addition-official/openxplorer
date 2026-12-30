// SPDX-License-Identifier: AGPL-3.0-only
//! Links on an SMB share that lead back to a folder they are in.
//!
//! The server follows its own links and shows them as folders, so a link to
//! `.`, to a home folder it lies in or to the whole drive (`proc/1/root`)
//! never ends for whoever walks into it: `self/self/self/…`. `GVfs` does not
//! say that such a folder is a link, but the server numbers its files, and a
//! folder with the number of one above it is that folder.

use std::time::SystemTime;

use super::cancellation::Cancellation;
use super::node::{ItemIdentity, Node, NodeInfo, NodeKind};
use crate::location::is_smb_server;

/// What tells a folder on a share from the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FolderMark {
    identity: ItemIdentity,
    /// Compared too, as a server can give one number to folders on two of
    /// its drives.
    modified: Option<SystemTime>,
}

impl NodeInfo {
    /// The mark of the folder this describes, when its server numbers it.
    pub(crate) fn folder_mark(&self) -> Option<FolderMark> {
        let identity = self.identity.filter(|identity| identity.inode != 0)?;
        (self.kind == NodeKind::Directory).then_some(FolderMark {
            identity,
            modified: self.modified,
        })
    }
}

/// The folders a walk through an item on a share is in: those from the top
/// of the share down to the item, and those entered below it. Holds nothing
/// for an item elsewhere, where a link is seen to be one.
#[derive(Default)]
pub(crate) struct FoldersAbove {
    on_share: bool,
    folders: Vec<(Option<FolderMark>, Box<dyn Node>)>,
}

impl FoldersAbove {
    /// For a walk that starts in the folder `item`. A folder above it that
    /// cannot be asked about is left out.
    pub(crate) fn of(item: &dyn Node, cancel: &Cancellation) -> Self {
        let mut above = Self {
            on_share: item.is_on_share(),
            folders: Vec::new(),
        };
        let mut folder = above.on_share.then(|| same_node(item)).flatten();
        while let Some(node) = folder.filter(|node| !is_smb_server(&node.uri())) {
            folder = node.parent();
            above.folders.push((mark_of(node.as_ref(), cancel), node));
        }
        above
    }

    /// Goes into the folder `node`, which `mark` tells from others.
    pub(crate) fn enter(&mut self, node: &dyn Node, mark: Option<FolderMark>) {
        if let Some(node) = self.on_share.then(|| same_node(node)).flatten() {
            self.folders.push((mark, node));
        }
    }

    /// Comes back out of the folder entered last.
    pub(crate) fn leave(&mut self) {
        if self.on_share {
            self.folders.pop();
        }
    }

    /// Whether the folder `node`, which `mark` tells from others, is one the
    /// walk is in already.
    pub(crate) fn has(&self, node: &dyn Node, mark: Option<FolderMark>, cancel: &Cancellation) -> bool {
        let Some(mark) = mark.filter(|_| self.on_share) else {
            return false;
        };
        let mut same_number = self
            .folders
            .iter()
            .filter_map(|(above, folder)| above.map(|above| (above, folder)))
            .filter(|(above, _)| above.identity == mark.identity);
        // Something may have been written into the folder since the walk
        // went through it, such as the copy itself: both are asked again.
        same_number.any(|(above, folder)| {
            above.modified == mark.modified || {
                let now = mark_of(folder.as_ref(), cancel);
                now.is_some() && now == mark_of(node, cancel)
            }
        })
    }
}

/// The mark of the folder `node` now.
fn mark_of(node: &dyn Node, cancel: &Cancellation) -> Option<FolderMark> {
    node.info(Some(cancel)).ok()?.folder_mark()
}

/// `node` again, to keep.
fn same_node(node: &dyn Node) -> Option<Box<dyn Node>> {
    Some(node.parent()?.child(&node.name()))
}
