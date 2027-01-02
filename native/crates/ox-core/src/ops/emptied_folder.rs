// SPDX-License-Identifier: AGPL-3.0-only
//! A folder a merge emptied and removed, which Undo makes again as it was:
//! a private folder stays private, and keeps its color tags.

use std::io::ErrorKind;
use std::path::PathBuf;

use gio::prelude::*;

use super::context::on_worker;
use super::error::OpsError;
use crate::gio_node::GioNode;
use crate::transfer::{path_for_unix_modes, FolderAccess};

/// A folder to make again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmptiedFolder {
    /// Where it was.
    pub uri: String,
    /// Who may use it. `None` for one on a share or a device, or one that
    /// Undo made again: it is made as any new folder.
    access: Option<FolderAccess>,
}

impl EmptiedFolder {
    /// The folder at `uri` as it is now, read right before it is removed.
    pub async fn read(uri: &str) -> Self {
        let plain = Self::from(uri.to_owned());
        let uri = uri.to_owned();
        on_worker(move || Ok(Self::read_blocking(&uri)))
            .await
            .unwrap_or(plain)
    }

    /// [`Self::read`] on the calling thread.
    pub(super) fn read_blocking(uri: &str) -> Self {
        Self {
            uri: uri.to_owned(),
            access: path_for_unix_modes(&GioNode::new(uri)).and_then(|path| FolderAccess::of(&path)),
        }
    }

    /// Makes the folder, whose name must be free, in the folder around it,
    /// which is there.
    ///
    /// # Errors
    ///
    /// The refusal of the system.
    pub(super) fn make(&self, cancellable: &gio::Cancellable) -> Result<(), OpsError> {
        let folder = gio::File::for_uri(&self.uri);
        let local: Option<(PathBuf, &FolderAccess)> = folder.path().zip(self.access.as_ref());
        let made = match local {
            Some((path, access)) => access.make_folder(&path).map_err(|error| {
                let is_taken = error.kind() == ErrorKind::AlreadyExists;
                (is_taken, error.to_string())
            }),
            None => folder
                .make_directory(Some(cancellable))
                .map_err(|error| (error.matches(gio::IOErrorEnum::Exists), error.to_string())),
        };
        match made {
            Err((false, error)) => Err(OpsError::failed(error)),
            _ => Ok(()),
        }
    }
}

impl From<String> for EmptiedFolder {
    fn from(uri: String) -> Self {
        Self { uri, access: None }
    }
}
