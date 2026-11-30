//! Waiting for an answer to a request for confirmation.

use std::thread;
use std::time::Duration;

use jiff::Timestamp;

use super::Interrupt;
use crate::engine::{Answer, Confirmations, PendingError, PendingStore, Reply, Request};

/// Requests posted as files in a [`PendingStore`] and answered by
/// `nap confirm` and `nap skip`.
///
/// Waiting looks at the request file a few times a second, so an answer
/// takes effect at once, and stops when Nap is asked to stop.
#[derive(Debug, Clone)]
pub struct PendingConfirmations {
    store: PendingStore,
    interrupt: Interrupt,
}

impl PendingConfirmations {
    /// How often a waiting run looks for an answer.
    const POLL: Duration = Duration::from_millis(200);

    /// Requests kept in `store`; waiting ends early when `interrupt` is
    /// raised.
    pub fn new(store: PendingStore, interrupt: Interrupt) -> Self {
        Self { store, interrupt }
    }

    fn look(&self, request: &Request) -> Result<Option<Answer>, PendingError> {
        if self.interrupt.is_raised() {
            return Ok(Some(Answer::Interrupted));
        }
        let answer = match self.store.read(&request.rule)? {
            Some(found) if found.asked_at == request.asked_at => found.answer,
            // Removed by hand, or replaced: nobody answered this one.
            _ => return Ok(Some(Answer::None)),
        };
        Ok(match answer {
            Some(Reply::Yes) => Some(Answer::Yes),
            Some(Reply::No) => Some(Answer::No),
            None if Timestamp::now() >= request.deadline => Some(Answer::None),
            None => None,
        })
    }
}

impl Confirmations for PendingConfirmations {
    fn post(&mut self, request: &Request) -> Result<(), PendingError> {
        self.store.post(request)
    }

    fn wait(&mut self, request: &Request) -> Result<Answer, PendingError> {
        let answer = loop {
            match self.look(request) {
                Ok(Some(answer)) => break Ok(answer),
                Ok(None) => thread::sleep(Self::POLL),
                Err(error) => break Err(error),
            }
        };
        // Whatever the answer, the request is done with.
        self.store.remove(request)?;
        answer
    }

    fn withdraw(&mut self, request: &Request) {
        // Nothing more can be done about a request that cannot be removed;
        // it expires and the next daemon clears it.
        let _ = self.store.remove(request);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use tempfile::TempDir;

    use super::*;
    use crate::engine::CommandSpec;

    fn request(within: Duration) -> Request {
        let command = CommandSpec {
            program: "true".into(),
            args: vec![],
            cwd: None,
            env: BTreeMap::new(),
            timeout: None,
        };
        Request::new(
            "clean".parse().unwrap(),
            Timestamp::now(),
            within,
            &command,
            None,
        )
    }

    fn confirmations(directory: &TempDir) -> (PendingConfirmations, PendingStore, Interrupt) {
        let store = PendingStore::new(directory.path());
        let interrupt = Interrupt::new();
        (
            PendingConfirmations::new(store.clone(), interrupt.clone()),
            store,
            interrupt,
        )
    }

    #[test]
    fn an_answer_ends_the_wait_and_removes_the_request() {
        for (reply, answer) in [(Reply::Yes, Answer::Yes), (Reply::No, Answer::No)] {
            let directory = TempDir::new().unwrap();
            let (mut confirmations, store, _) = confirmations(&directory);
            let request = request(Duration::from_secs(60));
            confirmations.post(&request).unwrap();
            store
                .answer(&request.rule, reply, Timestamp::now())
                .unwrap();
            assert_eq!(confirmations.wait(&request).unwrap(), answer);
            assert_eq!(store.read(&request.rule).unwrap(), None);
        }
    }

    #[test]
    fn no_answer_by_the_deadline_is_no_answer() {
        let directory = TempDir::new().unwrap();
        let (mut confirmations, store, _) = confirmations(&directory);
        let request = request(Duration::from_millis(300));
        confirmations.post(&request).unwrap();
        assert_eq!(confirmations.wait(&request).unwrap(), Answer::None);
        assert_eq!(store.read(&request.rule).unwrap(), None);
    }

    #[test]
    fn stopping_ends_the_wait() {
        let directory = TempDir::new().unwrap();
        let (mut confirmations, store, interrupt) = confirmations(&directory);
        let request = request(Duration::from_secs(3600));
        confirmations.post(&request).unwrap();
        interrupt.raise();
        assert_eq!(confirmations.wait(&request).unwrap(), Answer::Interrupted);
        assert_eq!(store.read(&request.rule).unwrap(), None);
    }

    #[test]
    fn a_removed_request_was_not_answered() {
        let directory = TempDir::new().unwrap();
        let (mut confirmations, store, _) = confirmations(&directory);
        let request = request(Duration::from_secs(3600));
        confirmations.post(&request).unwrap();
        store.clear().unwrap();
        assert_eq!(confirmations.wait(&request).unwrap(), Answer::None);
    }
}
