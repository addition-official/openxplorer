// SPDX-License-Identifier: AGPL-3.0-only
//! Files whose download broke off part way.
//!
//! When the connection to a `WebDAV` server ends early, `GVfs` takes that
//! for the end of the file, and GIO reports the copy as a success; so does
//! an FTP server's file read in blocks. A move would then remove the
//! original, and Replace a good file. So what arrived from a server is
//! measured before it counts as copied.

use super::cancellation::Cancellation;
use super::error::TransferError;
use super::node::{Node, NodeInfo};
use super::stream_copy::wrong_size;

/// Refuses `target`, just copied from the regular file `source`, when
/// `source` is on a server and more of it is there than arrived. `before`
/// is what `source` was before it was copied; one somebody made shorter
/// meanwhile did arrive whole.
///
/// # Errors
///
/// [`TransferError::Failed`] for a file that was cut short. What arrived
/// stays, for the caller's cleanup.
pub(crate) fn check_arrived_whole(
    source: &dyn Node,
    before: &NodeInfo,
    target: &dyn Node,
    cancel: &Cancellation,
) -> Result<(), TransferError> {
    // A share's files are counted as they are read (`gio_node::share_copy`).
    if before.size == 0 || !source.is_on_server() || source.is_on_share() {
        return Ok(());
    }
    // A server that cannot say what it just stored is no reason to fail.
    let arrived = match target.info(Some(cancel)) {
        Ok(copy) if copy.size < before.size => copy.size,
        _ => return Ok(()),
    };
    if let Some(folder) = source.parent().filter(|folder| folder.is_remembered()) {
        let _ = folder.refresh_listing(Some(cancel));
    }
    match source.info(Some(cancel)) {
        Ok(now) if now.size == arrived => Ok(()),
        Ok(now) => Err(wrong_size(arrived, now.size)),
        // The server is gone, as the connection was.
        Err(_) => Err(wrong_size(arrived, before.size)),
    }
}
