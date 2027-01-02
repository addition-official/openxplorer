// SPDX-License-Identifier: AGPL-3.0-only
//! Downloads from a server whose connection breaks off part way: `GVfs`
//! takes the end of a WebDAV connection, and of an FTP one read in blocks,
//! for the end of the file and reports success.

use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ox_core::transfer::{Cancellation, ConflictPolicy, FailureAnswer, Node, TransferError};

use crate::transfer_support::{
    local::{local_path_of, LocalNode, Provider},
    *,
};

const WHOLE: &str = "a made-up report of 34 characters.";
const CUT: &str = "a made-up";

/// What the question says about a file that was cut short.
const MESSAGE: &str =
    "The copy is 9 bytes, but the original is 34 bytes, so it was not kept. Nothing was published.";

/// A server that breaks off the first download of a file called `film…`
/// and reports it as a success. It cannot move by itself, as to
/// another drive.
struct Breaking {
    breaks: AtomicBool,
    /// Somebody shortens the original on the server instead.
    shortens: bool,
}

impl Breaking {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            breaks: AtomicBool::new(true),
            shortens: false,
        })
    }
}

impl Provider for Breaking {
    fn is_on_server(&self) -> bool {
        true
    }

    fn copy_file(
        &self,
        node: &LocalNode,
        target: &dyn Node,
        cancel: &Cancellation,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), TransferError> {
        let breaks = node.uri().contains("/film") && self.breaks.swap(false, Ordering::SeqCst);
        if !breaks {
            return node.local_copy_file(target, cancel, progress);
        }
        if self.shortens {
            write(node.local_path(), CUT);
        }
        write(&local_path_of(target), CUT);
        progress(CUT.len() as u64, WHOLE.len() as u64);
        Ok(())
    }

    fn move_native(
        &self,
        node: &LocalNode,
        target: &dyn Node,
        cancel: Option<&Cancellation>,
    ) -> Result<(), TransferError> {
        if node.uri().contains("/source/") {
            return Err(TransferError::NotSupported("Another drive.".into()));
        }
        node.local_move_native(target, cancel)
    }

    fn replace_native(
        &self,
        node: &LocalNode,
        target: &dyn Node,
        cancel: Option<&Cancellation>,
    ) -> Result<(), TransferError> {
        if node.uri().contains("/source/") {
            return Err(TransferError::NotSupported("Another drive.".into()));
        }
        node.local_replace_native(target, cancel)
    }
}

/// A move never removes the original of a file that did not arrive whole,
/// and a replaced file stays; the user is asked and can try again.
///
/// parity: XFER-013, XFER-001
#[test]
fn a_download_cut_short_is_never_taken_for_the_whole_file() {
    for request in [
        Request::Copy(ConflictPolicy::Replace),
        Request::Move(ConflictPolicy::Replace),
    ] {
        for answer in [FailureAnswer::Skip, FailureAnswer::Retry] {
            let fixture = Fixture::new();
            let film = fixture.replacement_source("film.bin", WHOLE, "the good old one");
            let questions = Arc::new(Mutex::new(Vec::new()));
            let asked = Arc::clone(&questions);
            let mut engine = fixture
                .engine(Breaking::new())
                .with_move_by_copying_question(|_| true)
                .with_failure_question(move |item| {
                    asked.lock().unwrap().push(item.error.clone());
                    answer
                });

            let result = fixture.run(&mut engine, &[&film], request);

            let case = format!("{request:?}, {answer:?}: {result:?}");
            assert_eq!(*questions.lock().unwrap(), [MESSAGE], "{case}");
            let there = read(&fixture.destination_folder.join("film.bin"));
            if answer == FailureAnswer::Skip {
                assert_eq!(there, "the good old one", "{case}");
                assert_eq!(read(&film), WHOLE, "{case}");
            } else {
                assert_eq!(there, WHOLE, "{case}");
                assert_eq!(film.exists(), matches!(request, Request::Copy(_)), "{case}");
            }
            fixture.assert_no_staging();
        }
    }
}

/// Inside a folder only the file that was cut short is asked about, one
/// file at a time and among many copied at once, and a move keeps it.
///
/// parity: XFER-013, OPS-047
#[test]
fn a_file_cut_short_in_a_folder_is_asked_about_alone() {
    for workers in [1, 4] {
        let fixture = Fixture::new();
        let trip = fixture.source_folder.join("trip");
        fs::create_dir(&trip).unwrap();
        for index in 0..12 {
            write(&trip.join(format!("photo{index}")), WHOLE);
        }
        write(&trip.join("film.bin"), WHOLE);
        let questions = Arc::new(Mutex::new(Vec::new()));
        let asked = Arc::clone(&questions);
        let mut engine = fixture
            .engine(Breaking::new())
            .with_copy_workers(workers)
            .with_move_by_copying_question(|_| true)
            .with_failure_question(move |item| {
                asked.lock().unwrap().push(item.error.clone());
                FailureAnswer::Skip
            });

        let result = fixture.run(&mut engine, &[&trip], Request::Move(ConflictPolicy::Skip));

        assert_eq!(
            *questions.lock().unwrap(),
            [MESSAGE],
            "{workers} at once: {result:?}"
        );
        assert_eq!(list(&fixture.destination_folder.join("trip")).len(), 12);
        assert_eq!(read(&trip.join("film.bin")), WHOLE);
    }
}

/// A file somebody made shorter on the server while it was copied did
/// arrive whole.
///
/// parity: XFER-001
#[test]
fn a_file_made_shorter_on_the_server_is_copied() {
    let fixture = Fixture::new();
    let film = fixture.source_folder.join("film.bin");
    write(&film, WHOLE);
    let server = Breaking {
        breaks: AtomicBool::new(true),
        shortens: true,
    };

    let result = fixture.copy(Arc::new(server), &[&film], ConflictPolicy::Skip);

    assert!(result.errors.is_empty(), "{result:?}");
    assert_eq!(read(&fixture.destination_folder.join("film.bin")), CUT);
}
