// SPDX-License-Identifier: AGPL-3.0-only
//! Links on a destination that refuses them without saying so beforehand,
//! as SMB and WebDAV shares do (XFER-028): only the link is asked about
//! and left out, never the folder it is in.

use std::fs;
use std::os::unix::fs::symlink;
use std::sync::{Arc, Mutex};

use ox_core::transfer::{
    Cancellation, ConflictPolicy, FailureAnswer, FailureCause, Node, NodeKind, TransferError,
    UnstorableAnswer, UnstorableReason,
};

use crate::transfer_support::{
    local::{LocalNode, Provider},
    *,
};

/// A share: nothing moves there natively, and it refuses links.
struct Share;

impl Provider for Share {
    fn copy_file(
        &self,
        node: &LocalNode,
        target: &dyn Node,
        cancel: &Cancellation,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), TransferError> {
        if node.local_info(None)?.kind == NodeKind::Symlink {
            return Err(TransferError::NotSupported(
                "The request is not supported.".into(),
            ));
        }
        node.local_copy_file(target, cancel, progress)
    }

    fn move_native(
        &self,
        node: &LocalNode,
        target: &dyn Node,
        cancel: Option<&Cancellation>,
    ) -> Result<(), TransferError> {
        let from_staging = node.uri().contains(".winspace-transfer-");
        if from_staging {
            node.local_move_native(target, cancel)
        } else {
            Err(TransferError::NotSupported("Another file system.".into()))
        }
    }
}

/// Runs `request` on a folder with a link and on a link alone; returns the
/// fixture, the result and the names asked about.
fn run(
    request: Request,
    answer: UnstorableAnswer,
) -> (Fixture, ox_core::transfer::TransferResult, Vec<String>) {
    let fixture = Fixture::new();
    let folder = fixture.source_folder.join("project");
    fs::create_dir(&folder).unwrap();
    write(&folder.join("a.txt"), "a");
    write(&folder.join("z.txt"), "z");
    symlink("a.txt", folder.join("latest")).unwrap();
    let alone = fixture.source_folder.join("shortcut");
    symlink("project", &alone).unwrap();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let questions = Arc::clone(&asked);
    let mut engine = fixture
        .engine(Arc::new(Share))
        .with_move_by_copying_question(|_| true)
        .with_failure_question(|item| {
            // Only the notice that a move kept its original.
            assert_eq!(item.cause, FailureCause::NeedsAttention, "asked about {item:?}");
            FailureAnswer::Skip
        })
        .with_unstorable_question(move |item| {
            assert_eq!(item.reason, UnstorableReason::SymbolicLink);
            questions.lock().unwrap().push(item.name.clone());
            answer
        });
    let result = fixture.run(&mut engine, &[&folder, &alone], request);
    let asked = asked.lock().unwrap().clone();
    (fixture, result, asked)
}

/// parity: XFER-028
#[test]
fn a_link_a_share_refuses_is_left_out_and_its_folder_is_copied() {
    let (fixture, result, asked) = run(Request::Copy(ConflictPolicy::Skip), UnstorableAnswer::Skip);

    assert!(result.errors.is_empty(), "{result:?}");
    assert_eq!(list(&fixture.destination_folder), ["project"]);
    assert_eq!(
        list(&fixture.destination_folder.join("project")),
        ["a.txt", "z.txt"]
    );
    assert_eq!(asked, ["latest", "shortcut"]);
    fixture.assert_no_staging();
}

/// A link that was left out must not be lost: the move keeps the original
/// folder, and the link selected by itself.
///
/// parity: XFER-013, XFER-028
#[test]
fn a_move_keeps_the_original_of_a_folder_whose_link_was_left_out() {
    let (fixture, result, asked) = run(Request::Move(ConflictPolicy::Skip), UnstorableAnswer::SkipAll);

    assert_eq!(asked, ["latest"], "Skip all answers the second link too");
    assert_eq!(result.errors.len(), 1, "{result:?}");
    let original = fixture.source_folder.join("project");
    assert_eq!(list(&original), ["a.txt", "latest", "z.txt"]);
    assert!(fs::symlink_metadata(fixture.source_folder.join("shortcut")).is_ok());
}

/// parity: XFER-028
#[test]
fn cancel_at_a_refused_link_stops_the_copy() {
    let (fixture, result, asked) = run(Request::Copy(ConflictPolicy::Skip), UnstorableAnswer::Cancel);

    assert!(result.cancelled, "{result:?}");
    assert_eq!(asked, ["latest"]);
    assert!(list(&fixture.destination_folder).is_empty());
}
