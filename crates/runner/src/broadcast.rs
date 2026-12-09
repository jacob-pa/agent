use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::future::poll_fn;
use core::task::{Poll, Waker};

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;

pub struct Broadcast<T> {
    log: Mutex<CriticalSectionRawMutex, RefCell<Log<T>>>,
}

pub struct Receiver<'a, T> {
    broadcast: &'a Broadcast<T>,
    next: u64,
}

#[derive(Debug, PartialEq)]
pub struct Lagged;

struct Log<T> {
    events: VecDeque<T>,
    first: u64,
    capacity: usize,
    waiting: Vec<Waker>,
}

impl<T: Clone> Broadcast<T> {
    pub fn new(capacity: usize) -> Self {
        Self {
            log: Mutex::new(RefCell::new(Log::new(capacity))),
        }
    }

    pub fn send(&self, event: T) {
        let waiting = self.with(|log| log.push(event));
        waiting.into_iter().for_each(Waker::wake);
    }

    pub fn subscribe(&self) -> Receiver<'_, T> {
        Receiver {
            broadcast: self,
            next: self.with(|log| log.end()),
        }
    }

    fn with<R>(&self, action: impl FnOnce(&mut Log<T>) -> R) -> R {
        self.log.lock(|log| action(&mut log.borrow_mut()))
    }
}

impl<T: Clone> Receiver<'_, T> {
    pub async fn recv(&mut self) -> Result<T, Lagged> {
        poll_fn(|context| self.poll_recv(context.waker())).await
    }

    pub fn try_recv(&mut self) -> Option<Result<T, Lagged>> {
        self.broadcast.with(|log| log.read(&mut self.next))
    }

    fn poll_recv(&mut self, waker: &Waker) -> Poll<Result<T, Lagged>> {
        self.broadcast.with(|log| match log.read(&mut self.next) {
            Some(event) => Poll::Ready(event),
            None => {
                log.wait(waker);
                Poll::Pending
            }
        })
    }
}

impl<T: Clone> Log<T> {
    fn new(capacity: usize) -> Self {
        Self {
            events: VecDeque::new(),
            first: 0,
            capacity: capacity.max(1),
            waiting: Vec::new(),
        }
    }

    fn push(&mut self, event: T) -> Vec<Waker> {
        if self.events.len() == self.capacity {
            self.events.pop_front();
            self.first += 1;
        }
        self.events.push_back(event);
        core::mem::take(&mut self.waiting)
    }

    fn end(&self) -> u64 {
        self.first + self.events.len() as u64
    }

    fn read(&self, next: &mut u64) -> Option<Result<T, Lagged>> {
        if *next < self.first {
            *next = self.first;
            return Some(Err(Lagged));
        }
        let offset = usize::try_from(*next - self.first).ok()?;
        let event = self.events.get(offset)?.clone();
        *next += 1;
        Some(Ok(event))
    }

    fn wait(&mut self, waker: &Waker) {
        if !self.waiting.iter().any(|waiting| waiting.will_wake(waker)) {
            self.waiting.push(waker.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn drain(receiver: &mut Receiver<'_, u32>) -> Vec<Result<u32, Lagged>> {
        std::iter::from_fn(|| receiver.try_recv()).collect()
    }

    #[test]
    fn receiver_gets_events_sent_after_subscribing() {
        let broadcast = Broadcast::new(4);
        broadcast.send(1);
        let mut receiver = broadcast.subscribe();
        broadcast.send(2);
        assert_eq!(drain(&mut receiver), [Ok(2)]);
    }

    #[test]
    fn every_receiver_gets_every_event() {
        let broadcast = Broadcast::new(4);
        let (mut first, mut second) = (broadcast.subscribe(), broadcast.subscribe());
        broadcast.send(1);
        assert_eq!(drain(&mut first), [Ok(1)]);
        assert_eq!(drain(&mut second), [Ok(1)]);
    }

    #[test]
    fn slow_receiver_is_told_it_lagged_then_resumes_at_oldest() {
        let broadcast = Broadcast::new(2);
        let mut receiver = broadcast.subscribe();
        (1..=3).for_each(|event| broadcast.send(event));
        assert_eq!(drain(&mut receiver), [Err(Lagged), Ok(2), Ok(3)]);
    }

    #[test]
    fn zero_capacity_still_holds_one_event() {
        let broadcast = Broadcast::new(0);
        let mut receiver = broadcast.subscribe();
        broadcast.send(1);
        assert_eq!(drain(&mut receiver), [Ok(1)]);
    }

    #[tokio::test]
    async fn recv_waits_for_the_next_event() {
        let broadcast: &'static Broadcast<u32> = Box::leak(Box::new(Broadcast::new(4)));
        let mut receiver = broadcast.subscribe();
        let waiting = tokio::spawn(async move { receiver.recv().await });
        tokio::time::sleep(Duration::from_millis(10)).await;
        broadcast.send(7);
        assert_eq!(waiting.await.unwrap(), Ok(7));
    }

    #[tokio::test]
    async fn recv_returns_buffered_event_at_once() {
        let broadcast = Broadcast::new(4);
        let mut receiver = broadcast.subscribe();
        broadcast.send(1);
        assert_eq!(receiver.recv().await, Ok(1));
    }
}
