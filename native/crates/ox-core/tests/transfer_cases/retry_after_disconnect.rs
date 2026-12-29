// SPDX-License-Identifier: AGPL-3.0-only
//! Try Again after the server a copy goes to was away: what the first
//! attempt left there goes too (XFER-002, OPS-047).

use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ox_core::transfer::{Cancellation, ConflictPolicy, FailureAnswer, Node, NodeInfo, TransferError};

use crate::transfer_support::{
    local::{LocalNode, Provider},
    *,
};

/// A server that goes away in the middle of the first copy, and with it
/// every answer about what is on it.
#[derive(Default)]
struct Server {
    is_away: AtomicBool,
    was_away: AtomicBool,
}

impl Server {
    fn answer(&self) -> Result<(), TransferError> {
        if self.is_away.load(Ordering::SeqCst) {
            Err(TransferError::NotMounted("The device is not ready.".into()))
        } else {
            Ok(())
        }
    }
}

/// The fixture's destination as a folder on that server.
struct OnServer(Arc<Server>);

impl Provider for OnServer {
    fn is_on_server(&self) -> bool {
        true
    }

    fn uri(&self, node: &LocalNode) -> String {
        let uri = file_uri(node.local_path());
        if uri.contains("/destination") {
            uri.replace("file://", "sftp://nas")
        } else {
            uri
        }
    }

    fn info(&self, node: &LocalNode, cancel: Option<&Cancellation>) -> Result<NodeInfo, TransferError> {
        if node.uri().starts_with("sftp:") {
            self.0.answer()?;
        }
        node.local_info(cancel)
    }

    fn copy_file(
        &self,
        node: &LocalNode,
        target: &dyn Node,
        cancel: &Cancellation,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), TransferError> {
        if !self.0.was_away.swap(true, Ordering::SeqCst) {
            fs::write(local::local_path_of(target), "half")?;
            self.0.is_away.store(true, Ordering::SeqCst);
            return self.0.answer();
        }
        // Back only now: nothing could be removed before the retry.
        self.0.is_away.store(false, Ordering::SeqCst);
        node.local_copy_file(target, cancel, progress)
    }

    fn move_native(
        &self,
        node: &LocalNode,
        target: &dyn Node,
        cancel: Option<&Cancellation>,
    ) -> Result<(), TransferError> {
        self.0.answer()?;
        node.local_move_native(target, cancel)
    }
}

/// parity: XFER-002, OPS-047
#[test]
fn staging_of_an_attempt_the_server_left_goes_once_the_retry_worked() {
    let fixture = Fixture::new();
    let source = fixture.source_folder.join("plan.txt");
    write(&source, "the whole plan");
    let provider: Arc<dyn Provider> = Arc::new(OnServer(Arc::default()));
    let asked = Arc::new(Mutex::new(Vec::new()));
    let asking = Arc::clone(&asked);
    let mut engine = fixture.engine(provider).with_failure_question(move |item| {
        asking.lock().unwrap().push(item.error.clone());
        FailureAnswer::Retry
    });

    let result = fixture.run(&mut engine, &[&source], Request::Copy(ConflictPolicy::Skip));

    assert_eq!(*asked.lock().unwrap(), ["The device is not ready."]);
    assert!(
        result.errors.is_empty() && result.recovery.is_empty(),
        "{result:?}"
    );
    assert_eq!(list(&fixture.destination_folder), ["plan.txt"]);
    assert_eq!(
        read(&fixture.destination_folder.join("plan.txt")),
        "the whole plan"
    );
}
