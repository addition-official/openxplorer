// SPDX-License-Identifier: AGPL-3.0-only
//! A server that stops answering in the middle of a copy (OPS-022): Cancel
//! ends the operation, and the unfinished copy goes once the server is back.

use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use ox_core::transfer::{Cancellation, ConflictPolicy, Node, NodeInfo, TransferError};

use crate::transfer_support::{
    local::{LocalNode, Provider},
    *,
};

/// Whether the server is hanging, and who waits for it.
#[derive(Default)]
struct Line {
    hangs: Mutex<bool>,
    changed: Condvar,
}

impl Line {
    fn set(&self, hangs: bool) {
        *self.hangs.lock().unwrap() = hangs;
        self.changed.notify_all();
    }

    fn wait(&self) {
        let hangs = self.hangs.lock().unwrap();
        drop(self.changed.wait_while(hangs, |hangs| *hangs).unwrap());
    }
}

/// A server whose answers about staging wait for the line, as `GVfs` waits
/// for a call nobody can cancel.
struct Server(Arc<Line>);

impl Provider for Server {
    fn is_on_server(&self) -> bool {
        true
    }

    fn info(&self, node: &LocalNode, cancel: Option<&Cancellation>) -> Result<NodeInfo, TransferError> {
        if cancel.is_none() && node.uri().contains(".winspace-transfer-") {
            self.0.wait();
        }
        node.local_info(cancel)
    }
}

/// parity: OPS-022, XFER-002
#[test]
fn cancel_ends_a_copy_to_a_server_that_hangs_and_its_staging_goes_later() {
    let fixture = Fixture::new();
    let source = fixture.source_folder.join("large");
    fs::write(&source, random_bytes(262_144)).expect("write the source");
    let line = Arc::new(Line::default());
    let (hanging, cancel) = (Arc::clone(&line), fixture.cancel.clone());
    let told = Arc::new(Mutex::new(Vec::new()));
    let telling = Arc::clone(&told);
    let mut engine = fixture
        .engine(Arc::new(Server(Arc::clone(&line))))
        .with_failure_question(move |item| {
            telling.lock().unwrap().push(item.error.clone());
            ox_core::transfer::FailureAnswer::Skip
        })
        .with_progress(move |progress| {
            if progress.bytes.is_some_and(|bytes| bytes.file_written > 0) {
                hanging.set(true);
                cancel.cancel();
            }
        });
    let started = Instant::now();

    let result = fixture.run(&mut engine, &[&source], Request::Copy(ConflictPolicy::Skip));

    assert!(result.cancelled, "{result:?}");
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
    let left = list(&fixture.destination_folder);
    assert_eq!(left.len(), 1, "{left:?}");
    let told = told.lock().unwrap().clone();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(
        told[0].starts_with("The server does not answer") && told[0].contains(&left[0]),
        "{told:?}"
    );

    line.set(false);
    while !list(&fixture.destination_folder).is_empty() {
        assert!(started.elapsed() < Duration::from_secs(60), "the staging stayed");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(source.exists());
}

/// A server that is gone, and says so at once.
struct GoneServer(Arc<AtomicBool>);

impl Provider for GoneServer {
    fn is_on_server(&self) -> bool {
        true
    }

    fn info(&self, node: &LocalNode, cancel: Option<&Cancellation>) -> Result<NodeInfo, TransferError> {
        if cancel.is_none() && self.0.load(Ordering::SeqCst) {
            return Err(TransferError::failed(
                "The remote computer refused the network connection.",
            ));
        }
        node.local_info(cancel)
    }
}

/// parity: OPS-022, XFER-002
#[test]
fn staging_on_a_server_that_refuses_connections_goes_once_it_is_back() {
    let fixture = Fixture::new();
    let source = fixture.source_folder.join("large");
    fs::write(&source, random_bytes(262_144)).expect("write the source");
    let is_gone = Arc::new(AtomicBool::new(false));
    let (going, cancel) = (Arc::clone(&is_gone), fixture.cancel.clone());
    let mut engine = fixture
        .engine(Arc::new(GoneServer(Arc::clone(&is_gone))))
        .with_progress(move |progress| {
            if progress.bytes.is_some_and(|bytes| bytes.file_written > 0) {
                going.store(true, Ordering::SeqCst);
                cancel.cancel();
            }
        });

    let result = fixture.run(&mut engine, &[&source], Request::Copy(ConflictPolicy::Skip));

    assert!(
        result.recovery[0].starts_with("The server does not answer"),
        "{result:?}"
    );
    assert_eq!(list(&fixture.destination_folder).len(), 1);
    is_gone.store(false, Ordering::SeqCst);
    let back = Instant::now();
    while !list(&fixture.destination_folder).is_empty() {
        assert!(back.elapsed() < Duration::from_secs(60), "the staging stayed");
        std::thread::sleep(Duration::from_millis(20));
    }
}
