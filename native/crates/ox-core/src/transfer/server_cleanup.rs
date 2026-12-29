// SPDX-License-Identifier: AGPL-3.0-only
//! Removing staging from a server that may not answer (OPS-022, XFER-002).
//!
//! Cleanup runs after the user's cancellation, so GIO's cancellable cannot
//! stop it, and on a server that hangs it took as long as the server did:
//! the operation said "Cancelling…" until then. So it runs on a thread of
//! its own. A cancelled operation waits for it only a moment, then tells
//! the user what is still there and ends; the thread keeps trying for ten
//! minutes, so the unfinished copy goes once the server answers. So it
//! does for a server that is not there at all, which says so at once.

use std::sync::mpsc::{channel, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use super::cancellation::Cancellation;
use super::error::TransferError;
use super::node::{ItemIdentity, Node};
use super::staged_copy::Stage;
use super::staging::{discard_stage, StagingPlace};
use crate::system_error::{self, SystemError};

/// How often the waiting operation looks whether the user cancelled.
const POLL: Duration = Duration::from_millis(50);

/// How long a cancelled operation waits for the server.
const PATIENCE: Duration = Duration::from_secs(3);

/// How long staging the user was told about is tried again.
const KEEP_TRYING: Duration = Duration::from_mins(10);

/// The first wait between those tries, doubled up to [`LONGEST_WAIT`].
const FIRST_WAIT: Duration = Duration::from_millis(500);

/// The longest wait between two tries.
const LONGEST_WAIT: Duration = Duration::from_secs(15);

/// What a server that is away is reported as.
const AWAY: [SystemError; 10] = [
    system_error::BAD_NET_NAME,
    system_error::BAD_NETPATH,
    system_error::NETNAME_DELETED,
    system_error::DEVICE_NOT_CONNECTED,
    system_error::CONNECTION_REFUSED,
    system_error::CONNECTION_ABORTED,
    system_error::HOST_UNREACHABLE,
    system_error::NETWORK_UNREACHABLE,
    system_error::SEM_TIMEOUT,
    system_error::TIMEOUT,
];

/// What the user is told about staging on a server that did not answer.
pub(super) fn no_answer_report(uri: &str) -> String {
    crate::i18n::format_message(
        "The server does not answer, so the unfinished copy at {uri} could not be removed yet. \
         OpenXplorer keeps trying for ten minutes while it is open. If it is still there afterwards, \
         you can delete it.",
        &[("uri", uri)],
    )
}

/// Whether `error` says the server is not there, rather than that it
/// refused to remove something.
fn is_server_away(error: &TransferError) -> bool {
    let said = match error {
        TransferError::NotMounted(_) => return true,
        TransferError::Failed(said) => said,
        _ => return false,
    };
    let sentence = said
        .rsplit_once(": ")
        .map_or(said.as_str(), |(_, sentence)| sentence);
    SystemError::from_sentence(sentence).is_some_and(|found| AWAY.contains(&found))
}

/// Removes `stage` from its server, on a thread of its own. `None` when the
/// server is away, or the user cancelled and it did not answer in time; the
/// thread then keeps trying.
pub(super) fn discard_on_server(
    stage: Stage,
    created: Option<ItemIdentity>,
    place: StagingPlace,
    cancel: &Cancellation,
) -> Option<Result<(), TransferError>> {
    let (answers, answered) = channel();
    let spawned = thread::Builder::new()
        .name("staging-cleanup".to_owned())
        .spawn(move || {
            let discard = || discard_stage(stage.root(), created, place, &thread::sleep);
            let discarded = discard();
            let failed = discarded.is_err();
            let is_away = discarded.as_ref().is_err_and(is_server_away);
            let answer = if is_away { None } else { Some(discarded) };
            // The operation ended without the answer.
            let was_left = answers.send(answer).is_err();
            if failed && (is_away || was_left) {
                keep_trying(stage.root(), discard);
            }
        });
    if let Err(error) = spawned {
        return Some(Err(error.into()));
    }
    let mut cancelled_at: Option<Instant> = None;
    loop {
        match answered.recv_timeout(POLL) {
            Ok(answer) => return answer,
            Err(RecvTimeoutError::Disconnected) => return None,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if cancel.is_cancelled() && cancelled_at.get_or_insert_with(Instant::now).elapsed() >= PATIENCE {
            return None;
        }
    }
}

/// Tries `discard` again until it works, `stage` is gone or the time is up.
/// The first tries can fail although the server is back: it still holds the
/// file of the copy that was left behind open.
fn keep_trying(stage: &dyn Node, discard: impl Fn() -> Result<(), TransferError>) {
    let started = Instant::now();
    let mut wait = FIRST_WAIT;
    while started.elapsed() < KEEP_TRYING {
        thread::sleep(wait);
        wait = (wait * 2).min(LONGEST_WAIT);
        if discard().is_ok() || stage.info(None).is_err_and(|error| error.is_not_found()) {
            return;
        }
    }
    glib::g_debug!(crate::LOG_DOMAIN, "Staging stays at {}", stage.uri());
}
