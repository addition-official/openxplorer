// SPDX-License-Identifier: AGPL-3.0-only
//! Folders on an SMB share that are links on the server (XFER-015): the
//! server shows them as folders, so nothing may be emptied through one.

use std::fs;
use std::os::unix::fs::symlink;
use std::sync::{Arc, Mutex};

use ox_core::transfer::{
    Cancellation, ConflictPolicy, FailureAnswer, FolderLinks, Node, NodeInfo, NodeKind, TransferEngine,
    TransferError,
};

use crate::transfer_support::{
    local::{path_from_uri, LocalNode, Provider},
    *,
};

/// A share whose server follows its links: a link to a folder is a folder.
struct Share;

impl Provider for Share {
    fn is_on_share(&self) -> bool {
        true
    }

    fn info(&self, node: &LocalNode, cancel: Option<&Cancellation>) -> Result<NodeInfo, TransferError> {
        let mut info = node.local_info(cancel)?;
        if node.local_path().is_dir() {
            info.kind = NodeKind::Directory;
        }
        Ok(info)
    }

    fn move_native(
        &self,
        node: &LocalNode,
        target: &dyn Node,
        cancel: Option<&Cancellation>,
    ) -> Result<(), TransferError> {
        if node.uri().contains(".winspace-transfer-") {
            node.local_move_native(target, cancel)
        } else {
            Err(TransferError::NotSupported("Another share.".into()))
        }
    }

    fn delete(&self, node: &LocalNode) -> Result<(), TransferError> {
        // The server removes a link only once its folder is empty.
        if node.local_path().is_dir() && fs::read_dir(node.local_path())?.next().is_some() {
            return Err(TransferError::failed("The directory is not empty."));
        }
        node.local_delete()
    }
}

/// Knows the links of the fixture, as the server's listings tell them.
#[derive(Debug, Default)]
struct Links {
    /// Whether the server says anything.
    silent: bool,
    asked: Mutex<Vec<String>>,
}

impl FolderLinks for Links {
    fn leads_elsewhere(&self, uri: &str, _cancel: &Cancellation) -> Option<bool> {
        let path = path_from_uri(uri);
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        self.asked.lock().unwrap().push(name);
        (!self.silent).then(|| path.is_symlink())
    }

    fn twin(&self, uri: &str, _cancel: &Cancellation) -> Option<String> {
        uri.ends_with("/latest").then(|| "Plans".to_owned())
    }
}

/// `project` with a real folder and a link to `valuable`, beside it.
fn fixture() -> Fixture {
    let fixture = Fixture::new();
    let (project, valuable) = (
        fixture.source_folder.join("project"),
        fixture.source_folder.join("valuable"),
    );
    fs::create_dir_all(project.join("sub")).unwrap();
    fs::create_dir(&valuable).unwrap();
    write(&project.join("sub/b.txt"), "b");
    write(&valuable.join("one.txt"), "precious");
    symlink("../valuable", project.join("linked")).unwrap();
    fixture
}

/// An engine that refuses links as `links` says, and what it asked.
fn engine(fixture: &Fixture, links: Arc<Links>) -> (TransferEngine, Arc<Mutex<Vec<String>>>) {
    let questions = Arc::new(Mutex::new(Vec::new()));
    let asked = Arc::clone(&questions);
    let engine = fixture
        .engine(Arc::new(Share))
        .with_folder_links(Some(links))
        .with_move_by_copying_question(|_| true)
        .with_failure_question(move |item| {
            asked.lock().unwrap().push(item.error.clone());
            FailureAnswer::Skip
        });
    (engine, questions)
}

/// parity: XFER-015
#[test]
fn a_folder_with_a_link_to_another_folder_is_not_deleted() {
    let fixture = fixture();
    let project = fixture.source_folder.join("project");
    let (mut engine, questions) = engine(&fixture, Arc::default());

    let result = fixture.run(&mut engine, &[&project], Request::Delete);

    assert!(result.done.is_empty(), "{result:?}");
    let questions = questions.lock().unwrap().clone();
    assert!(
        questions[0].starts_with("“linked” is a link to another folder on the server. Deleting it here"),
        "{questions:?}"
    );
    assert_eq!(read(&fixture.source_folder.join("valuable/one.txt")), "precious");
    assert_eq!(
        read(&project.join("sub/b.txt")),
        "b",
        "nothing went before the link was found"
    );
}

/// parity: XFER-013, XFER-015
#[test]
fn a_folder_with_a_link_to_another_folder_is_not_moved_by_copying() {
    let fixture = fixture();
    let project = fixture.source_folder.join("project");
    let (mut engine, questions) = engine(&fixture, Arc::default());

    let result = fixture.run(&mut engine, &[&project], Request::Move(ConflictPolicy::Skip));

    assert!(result.done.is_empty(), "{result:?}");
    assert!(questions.lock().unwrap()[0].contains("so nothing was moved"));
    assert_eq!(read(&fixture.source_folder.join("valuable/one.txt")), "precious");
    assert!(project.join("sub/b.txt").exists());
    assert_eq!(list(&fixture.destination_folder), [""; 0]);
}

/// A link beside its folder looks exactly like it, so neither is emptied.
///
/// parity: XFER-015
#[test]
fn a_link_beside_its_folder_is_not_deleted() {
    let fixture = Fixture::new();
    let plans = fixture.source_folder.join("Plans");
    fs::create_dir(&plans).unwrap();
    write(&plans.join("one.txt"), "precious");
    let latest = fixture.source_folder.join("latest");
    symlink("Plans", &latest).unwrap();
    let (mut engine, questions) = engine(&fixture, Arc::default());

    fixture.run(&mut engine, &[&latest], Request::Delete);

    let questions = questions.lock().unwrap().clone();
    assert!(
        questions[0].starts_with("“latest” and “Plans” are the same folder"),
        "{questions:?}"
    );
    assert_eq!(read(&plans.join("one.txt")), "precious");
}

/// Real folders go as before, each asked about once, and a server that
/// says nothing is asked no further.
///
/// parity: XFER-015
#[test]
fn real_folders_are_deleted_as_before() {
    for silent in [false, true] {
        let fixture = Fixture::new();
        let folder = fixture.source_folder.join("photos");
        fs::create_dir_all(folder.join("2026/summer")).unwrap();
        write(&folder.join("2026/summer/a.jpg"), "a");
        let links = Arc::new(Links {
            silent,
            ..Links::default()
        });
        let (mut engine, _) = engine(&fixture, Arc::clone(&links));

        let result = fixture.run(&mut engine, &[&folder], Request::Delete);

        assert!(result.errors.is_empty(), "{result:?}");
        assert!(!folder.exists());
        let asked = links.asked.lock().unwrap().clone();
        let expected: &[&str] = if silent {
            &["photos"]
        } else {
            &["photos", "2026", "summer"]
        };
        assert_eq!(asked, expected);
    }
}
