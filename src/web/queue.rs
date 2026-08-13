use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::mpsc::Sender;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::chat::Update;

pub struct Gate {
    permits: Arc<Semaphore>,
    waiting: AtomicUsize,
    max_queued: usize,
}

impl Gate {
    pub fn new(max_concurrent: usize, max_queued: usize) -> Self {
        Self {
            permits: Arc::new(Semaphore::new(max_concurrent)),
            waiting: AtomicUsize::new(0),
            max_queued,
        }
    }

    pub async fn enter(&self, updates: &Sender<Update>) -> Option<OwnedSemaphorePermit> {
        if let Ok(permit) = self.permits.clone().try_acquire_owned() {
            return Some(permit);
        }

        let position = self.waiting.fetch_add(1, Ordering::SeqCst) + 1;
        if position > self.max_queued {
            self.waiting.fetch_sub(1, Ordering::SeqCst);
            return None;
        }

        let _ = updates.send(Update::Queued(position)).await;
        let permit = self.permits.clone().acquire_owned().await.ok();
        self.waiting.fetch_sub(1, Ordering::SeqCst);

        // The browser can close while its question waits. Handing out the permit anyway spends a
        // prefill on an answer nobody reads, with the next live question stuck behind it.
        if updates.is_closed() {
            return None;
        }

        permit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel() -> (Sender<Update>, tokio::sync::mpsc::Receiver<Update>) {
        tokio::sync::mpsc::channel(16)
    }

    #[tokio::test]
    async fn a_free_permit_is_granted_without_a_queued_update() {
        let gate = Gate::new(1, 4);
        let (tx, mut rx) = channel();

        let permit = gate.enter(&tx).await;

        assert!(permit.is_some());
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn permits_run_side_by_side_up_to_the_limit() {
        let gate = Gate::new(3, 4);
        let (tx, _rx) = channel();

        let first = gate.enter(&tx).await;
        let second = gate.enter(&tx).await;
        let third = gate.enter(&tx).await;

        assert!(first.is_some() && second.is_some() && third.is_some());
    }

    #[tokio::test]
    async fn a_waiting_caller_learns_its_position_then_starts() {
        let gate = std::sync::Arc::new(Gate::new(1, 4));
        let (tx, mut rx) = channel();
        let held = gate.enter(&tx).await.expect("the first permit is free");

        let waiter = tokio::spawn({
            let gate = gate.clone();
            async move {
                let (tx, mut rx) = channel();
                let permit = gate.enter(&tx).await;
                let first = rx.recv().await;
                (permit.is_some(), first)
            }
        });

        tokio::task::yield_now().await;
        drop(held);
        let (granted, first) = waiter.await.expect("the waiter finishes");

        assert!(granted);
        assert!(matches!(first, Some(Update::Queued(1))));
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_full_queue_refuses_rather_than_waiting() {
        let gate = std::sync::Arc::new(Gate::new(1, 1));
        let (tx, _rx) = channel();
        let _held = gate.enter(&tx).await.expect("the first permit is free");

        let waiter = tokio::spawn({
            let gate = gate.clone();
            async move {
                let (tx, _rx) = channel();
                gate.enter(&tx).await.is_some()
            }
        });
        tokio::task::yield_now().await;

        let (tx, _rx) = channel();
        let refused = gate.enter(&tx).await;

        assert!(refused.is_none());
        drop(_held);
        assert!(waiter.await.expect("the waiter finishes"));
    }

    #[tokio::test]
    async fn a_waiter_whose_browser_left_does_not_take_a_permit() {
        let gate = std::sync::Arc::new(Gate::new(1, 4));
        let (tx, _rx) = channel();
        let held = gate.enter(&tx).await.expect("the first permit is free");

        let waiter = tokio::spawn({
            let gate = gate.clone();
            async move {
                let (tx, rx) = channel();
                drop(rx);
                gate.enter(&tx).await.is_some()
            }
        });
        tokio::task::yield_now().await;
        drop(held);

        assert!(!waiter.await.expect("the waiter finishes"));
    }

    #[tokio::test]
    async fn a_released_permit_makes_room_in_the_queue_again() {
        let gate = Gate::new(1, 1);
        let (tx, _rx) = channel();

        let first = gate.enter(&tx).await;
        drop(first);
        let second = gate.enter(&tx).await;

        assert!(second.is_some());
    }
}
