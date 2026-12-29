// SPDX-License-Identifier: AGPL-3.0-only
//! Copies to and from a server the user can walk away from (OPS-022).
//!
//! GIO cancels most calls to a server at once, but not all: writing to and
//! closing a file on a share wait for the server's answer whatever the
//! cancellable says, and `GVfs` waits with them. When the server hangs, or
//! the network cable is out, Cancel then did nothing until the server came
//! back. So such a copy runs on a helper thread, and the worker stops
//! waiting for it shortly after the user cancelled. The helper goes on
//! until its call returns, finds the copy cancelled and ends; what it left
//! in staging is removed by the engine as for any cancelled copy.
//!
//! Each worker keeps one helper for all its copies: `GVfs` opens a
//! connection of its own for every thread, which is too much for each of
//! thousands of small files.

use std::cell::RefCell;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use crate::transfer::{Cancellation, TransferError};

/// How often a waiting worker looks whether the user cancelled.
const POLL: Duration = Duration::from_millis(50);

/// How long a cancelled copy gets to end by itself, as it does when the
/// server answers.
const PATIENCE: Duration = Duration::from_secs(2);

/// A copy for the helper thread.
type Job = Box<dyn FnOnce() + Send>;

thread_local! {
    /// This worker's helper; its thread ends with the worker.
    static HELPER: RefCell<Option<Sender<Job>>> = const { RefCell::new(None) };
}

/// What the helper tells the worker.
enum Step<T> {
    /// `current` of `total` bytes are copied. The copy goes on once the
    /// sender is dropped, so a paused operation holds it.
    Progress {
        current: u64,
        total: u64,
        _go_on: Sender<()>,
    },
    /// The copy ended.
    Done(Result<T, TransferError>),
}

/// Runs `copy` on the helper thread and waits for it, passing its progress
/// on to `progress`, until it ends or the user cancelled and it did not end
/// in time.
///
/// # Errors
///
/// Whatever `copy` returns, and [`TransferError::Cancelled`] for a
/// cancelled copy left behind.
pub(super) fn wait_until_left<T: Send + 'static>(
    cancel: &Cancellation,
    progress: &mut dyn FnMut(u64, u64),
    copy: impl FnOnce(&Cancellation, &mut dyn FnMut(u64, u64)) -> Result<T, TransferError> + Send + 'static,
) -> Result<T, TransferError> {
    let (steps, taken) = channel::<Step<T>>();
    let token = cancel.clone();
    let mut job: Job = Box::new(move || {
        let mut report = |current: u64, total: u64| {
            let (go_on, wait) = channel::<()>();
            let step = Step::Progress {
                current,
                total,
                _go_on: go_on,
            };
            if steps.send(step).is_ok() {
                // Ends when the worker, or its queue, drops the sender.
                let _ = wait.recv();
            }
        };
        let copied = copy(&token, &mut report);
        let _ = steps.send(Step::Done(copied));
    });
    // A helper that is gone (its last job panicked) is replaced once.
    for _ in 0..2 {
        match hand_over(job)? {
            Some(refused) => job = refused,
            None => return wait_for(&taken, cancel, progress),
        }
    }
    Err(TransferError::failed(crate::i18n::gettext(
        "The operation could not be started.",
    )))
}

/// Gives `job` to this worker's helper, started when there is none; the
/// job comes back when that helper has ended.
fn hand_over(job: Job) -> Result<Option<Job>, TransferError> {
    HELPER.with(|helper| {
        let mut helper = helper.borrow_mut();
        let sender = match helper.take() {
            Some(sender) => sender,
            None => start_helper()?,
        };
        match sender.send(job) {
            Ok(()) => {
                *helper = Some(sender);
                Ok(None)
            }
            Err(refused) => Ok(Some(refused.0)),
        }
    })
}

/// Starts a helper thread, which ends once its sender is dropped.
fn start_helper() -> Result<Sender<Job>, TransferError> {
    let (sender, jobs) = channel::<Job>();
    std::thread::Builder::new()
        .name("server-copy".to_owned())
        .spawn(move || {
            for job in jobs {
                job();
            }
        })?;
    Ok(sender)
}

/// Waits for the helper as [`wait_until_left`] says.
fn wait_for<T>(
    taken: &std::sync::mpsc::Receiver<Step<T>>,
    cancel: &Cancellation,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<T, TransferError> {
    let mut cancelled_at: Option<Instant> = None;
    loop {
        match taken.recv_timeout(POLL) {
            Ok(Step::Progress { current, total, .. }) => progress(current, total),
            Ok(Step::Done(copied)) => return copied,
            Err(RecvTimeoutError::Timeout) => {}
            // The copy panicked, which its thread reported.
            Err(RecvTimeoutError::Disconnected) => {
                return Err(TransferError::failed(crate::system_error::UNSPECIFIED.message()));
            }
        }
        if cancel.is_cancelled() {
            let since = *cancelled_at.get_or_insert_with(Instant::now);
            if since.elapsed() >= PATIENCE {
                // The helper is still waiting for the server; the next copy
                // gets a new one.
                HELPER.with(|helper| helper.borrow_mut().take());
                return Err(TransferError::Cancelled);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier};
    use std::thread;

    use super::*;

    /// parity: OPS-022
    #[test]
    fn a_cancelled_copy_that_never_ends_is_left_behind() {
        let cancel = Cancellation::new();
        let server_is_back = Arc::new(Barrier::new(2));
        let server = Arc::clone(&server_is_back);
        let (ended, end) = channel();
        let started = Instant::now();
        let token = cancel.clone();

        let copied = wait_until_left(&cancel, &mut |_, _| token.cancel(), move |cancel, progress| {
            progress(1, 2);
            // As a write on a share: it ignores the cancellation.
            server.wait();
            let _ = ended.send(cancel.is_cancelled());
            Ok(())
        });

        assert_eq!(copied, Err(TransferError::Cancelled));
        assert!(started.elapsed() < Duration::from_secs(20));
        // The next copy does not wait behind the one left.
        let next = Cancellation::new();
        assert_eq!(wait_until_left(&next, &mut |_, _| {}, |_, _| Ok(7)), Ok(7));
        server_is_back.wait();
        assert_eq!(end.recv(), Ok(true), "the copy left behind saw the cancellation");
    }

    /// parity: OPS-021
    #[test]
    fn a_copy_waits_for_its_progress_and_keeps_its_helper() {
        let cancel = Cancellation::new();
        let mut seen = Vec::new();
        let helper_of = |cancel: &Cancellation| {
            wait_until_left(cancel, &mut |_, _| {}, |_, _| Ok(thread::current().id())).unwrap()
        };
        let first = helper_of(&cancel);

        let copied = wait_until_left(
            &cancel,
            &mut |current, total| {
                thread::sleep(Duration::from_millis(5));
                seen.push((current, total));
            },
            |_, progress| {
                for block in 1..=3 {
                    let reported = Instant::now();
                    progress(block, 3);
                    assert!(reported.elapsed() >= Duration::from_millis(5));
                }
                Err::<(), _>(TransferError::NoSpace("full".into()))
            },
        );

        assert_eq!(copied, Err(TransferError::NoSpace("full".into())));
        assert_eq!(seen, [(1, 3), (2, 3), (3, 3)]);
        assert_eq!(helper_of(&cancel), first);
        assert_ne!(first, thread::current().id());
    }
}
