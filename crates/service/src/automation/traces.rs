//! What a transaction leaves behind besides its history (AUT-006): the change's notification
//! events in the outbox, and the `updated` / `updated by` stamp. An ordinary change leaves
//! both. A scheduled rule decides per rule — `quiet` leaves no events for anything its run
//! changes, the on-change cascade included, and the stamp is its option, off by default. The
//! decision rides the transaction as a scoped task-local: every writer in it asks
//! [`Traces::current`] at its own finish point, so no signature carries it.

use std::future::Future;

use tokio::task_local;

/// The traces a transaction leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Traces {
    /// Queue the notification events of the change: the emails and inbox entries they become.
    pub notify: bool,
    /// Stamp the issue's `updated` / `updated by`.
    pub stamp: bool,
}

impl Traces {
    /// What an ordinary change leaves.
    pub const ALL: Self = Self {
        notify: true,
        stamp: true,
    };

    /// The traces of the transaction in progress; [`Self::ALL`] when nothing set any.
    pub fn current() -> Self {
        TRACES.try_with(|traces| *traces).unwrap_or(Self::ALL)
    }
}

task_local! {
    static TRACES: Traces;
}

/// Runs the body with these traces in force: every change it writes, through whichever finish
/// point, leaves what they say.
pub async fn with<R>(traces: Traces, body: impl Future<Output = R>) -> R {
    TRACES.scope(traces, body).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_ordinary_transaction_leaves_every_trace() {
        assert_eq!(Traces::current(), Traces::ALL);
        // A scope ends with its body.
        let inside = with(
            Traces {
                notify: false,
                stamp: false,
            },
            async { Traces::current() },
        )
        .await;
        assert_eq!(
            inside,
            Traces {
                notify: false,
                stamp: false
            }
        );
        assert_eq!(Traces::current(), Traces::ALL);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_scope_keeps_its_traces_over_awaits_and_the_sandbox_bridge() {
        // The engine runs the sandbox inside `block_in_place` and writes after it: the scope
        // must hold across both, on whatever thread the task resumes.
        let quiet = Traces {
            notify: false,
            stamp: true,
        };
        let (direct, parked, later) = with(quiet, async move {
            let direct = Traces::current();
            tokio::task::yield_now().await;
            let parked = tokio::task::block_in_place(Traces::current);
            tokio::task::yield_now().await;
            (direct, parked, Traces::current())
        })
        .await;
        assert_eq!((direct, parked, later), (quiet, quiet, quiet));
        assert_eq!(Traces::current(), Traces::ALL);
    }
}
