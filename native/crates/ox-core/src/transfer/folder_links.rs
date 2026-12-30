// SPDX-License-Identifier: AGPL-3.0-only
//! Folders on an SMB share that are links on the server (XFER-015).
//!
//! An SMB server follows its own symbolic links, so a link to a folder
//! looks like a folder of its own to every client: `GVfs` reports no
//! difference. Emptying it empties the folder it leads to, somewhere else
//! on the server. So before a folder on a share is permanently deleted, or
//! its original is removed after a move by copying, every folder in it is
//! asked about ([`FolderLinks`]), and one link keeps the whole item as it
//! is: the server has no way to remove such a link while its folder holds
//! anything.

use std::fmt;

use super::cancellation::Cancellation;
use super::error::TransferError;
use super::guard::{nesting_error, MAX_DEPTH};
use super::node::{Node, NodeKind};

/// Tells links the server follows from real folders.
pub trait FolderLinks: fmt::Debug + Send + Sync {
    /// Whether the folder at `uri`, on an SMB share, is a link that leads
    /// somewhere else; `None` when the server cannot be asked or does not
    /// say.
    fn leads_elsewhere(&self, uri: &str, cancel: &Cancellation) -> Option<bool>;

    /// The name of another folder beside the one at `uri` that is the same
    /// folder on the server: one of the two is a link to the other, and
    /// nothing says which.
    fn twin(&self, uri: &str, cancel: &Cancellation) -> Option<String>;
}

/// What a link in an item keeps from happening.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Blocked {
    /// The item's permanent deletion.
    Deletion,
    /// Its move to another drive, share or server.
    Move,
}

/// Refuses `source`, of `kind`, when it or a folder in it is a link on the
/// server. Nothing below a link is looked at. Where the server does not say
/// what a folder is, nothing is refused, as before.
///
/// # Errors
///
/// [`TransferError::Failed`] naming the link, a folder that cannot be
/// listed, the nesting limit or [`TransferError::Cancelled`].
pub(crate) fn refuse_linked_folders(
    links: &dyn FolderLinks,
    source: &dyn Node,
    kind: NodeKind,
    blocked: Blocked,
    cancel: &Cancellation,
) -> Result<(), TransferError> {
    if kind != NodeKind::Directory || !source.is_on_share() {
        return Ok(());
    }
    // Inside the item both would go, so only the item itself matters.
    if let Some(twin) = links.twin(&source.uri(), cancel) {
        return Err(twin_refusal(&source.display_name(), &twin, blocked));
    }
    let mut pending = vec![(None, 0)];
    while let Some((folder, depth)) = pending.pop() {
        cancel.check()?;
        if depth > MAX_DEPTH {
            return Err(nesting_error());
        }
        let folder: &dyn Node = folder.as_deref().unwrap_or(source);
        match links.leads_elsewhere(&folder.uri(), cancel) {
            Some(true) => return Err(refusal(&folder.display_name(), blocked)),
            Some(false) => {}
            None => {
                cancel.check()?;
                return Ok(());
            }
        }
        for child in folder.planning_children(cancel)? {
            let kind = match child.facts {
                Some((kind, _)) => kind,
                None => child.node.info(Some(cancel))?.kind,
            };
            if kind == NodeKind::Directory {
                pending.push((Some(child.node), depth + 1));
            }
        }
    }
    Ok(())
}

/// Why nothing was done to the folder `name`, which is the folder `other`
/// beside it too.
fn twin_refusal(name: &str, other: &str, blocked: Blocked) -> TransferError {
    let message = match blocked {
        Blocked::Deletion => crate::i18n::message_id(
            "“{name}” and “{other}” are the same folder on the server: one of them is a link. Deleting \
             one would delete the files in both, so nothing was deleted. Remove the link on the server \
             itself.",
        ),
        Blocked::Move => crate::i18n::message_id(
            "“{name}” and “{other}” are the same folder on the server: one of them is a link. Moving one \
             would take the files out of both, so nothing was moved. You can copy it instead.",
        ),
    };
    TransferError::failed(crate::i18n::format_message(
        message,
        &[("name", name), ("other", other)],
    ))
}

/// Why nothing was done to the item that holds, or is, the link `name`.
fn refusal(name: &str, blocked: Blocked) -> TransferError {
    let message = match blocked {
        Blocked::Deletion => crate::i18n::message_id(
            "“{name}” is a link to another folder on the server. Deleting it here would delete the \
             files in that folder, so nothing was deleted. Remove the link on the server itself.",
        ),
        Blocked::Move => crate::i18n::message_id(
            "“{name}” is a link to another folder on the server. Moving it would take the files out \
             of that folder, so nothing was moved. You can copy it instead.",
        ),
    };
    TransferError::failed(crate::i18n::format_message(message, &[("name", name)]))
}
