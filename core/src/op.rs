//! A running operation that the VM thread waits for in bounded slices.
//!
//! The Rust SDK revision this package builds on (d208221d1) does not show
//! blocking functions the host's cancellation flag (a later one does, #1257),
//! and a cancelled Okkama task stays pending until the native job returns.
//! So an operation runs on the adapter's runtime, and Okkama waits for it in
//! slices (`wait`): a cancelled task is released after at most one slice, and
//! dropping or cancelling the `Op` interrupts the operation on the server.
use crate::failure::Failure;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

/// A one-way stop request that async code can await.
#[derive(Debug, Default)]
pub struct Signal {
    raised: AtomicBool,
    notify: Notify,
}

impl Signal {
    pub fn raise(&self) {
        self.raised.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn raised(&self) -> bool {
        self.raised.load(Ordering::SeqCst)
    }

    /// Completes once raised.
    pub async fn wait(&self) {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.raised() {
                return;
            }
            notified.await;
        }
    }
}

#[derive(Debug)]
enum State<T> {
    Running,
    Done(Result<T, Failure>),
    Taken,
}

#[derive(Debug)]
struct Shared<T> {
    state: Mutex<State<T>>,
    ready: Condvar,
    cancel: Arc<Signal>,
}

/// The waiting side of an operation. Dropping it cancels a running operation.
#[derive(Debug)]
pub struct Op<T> {
    shared: Arc<Shared<T>>,
}

impl<T: Send + 'static> Op<T> {
    /// Starts body on the adapter's runtime; body watches the given signal.
    pub fn spawn<F, B>(body: B) -> Self
    where
        B: FnOnce(Arc<OpSignal>) -> F,
        F: Future<Output = Result<T, Failure>> + Send + 'static,
    {
        let shared = Arc::new(Shared {
            state: Mutex::new(State::Running),
            ready: Condvar::new(),
            cancel: Arc::new(Signal::default()),
        });
        let signal = Arc::new(OpSignal { signal: shared.cancel.clone() });
        let future = body(signal);
        let done = shared.clone();
        crate::runtime::runtime().spawn(async move {
            let result = future.await;
            let mut state = done.state.lock().unwrap_or_else(|poison| poison.into_inner());
            *state = State::Done(result);
            done.ready.notify_all();
        });
        Self { shared }
    }

    /// An operation that has already finished.
    pub fn ready(result: Result<T, Failure>) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State::Done(result)),
            ready: Condvar::new(),
            cancel: Arc::new(Signal::default()),
        });
        Self { shared }
    }

    /// Waits at most `slice`; true once the result is there.
    pub fn wait(&self, slice: Duration) -> bool {
        let state = self.shared.state.lock().unwrap_or_else(|poison| poison.into_inner());
        let (state, _) = self
            .shared
            .ready
            .wait_timeout_while(state, slice, |state| matches!(state, State::Running))
            .unwrap_or_else(|poison| poison.into_inner());
        !matches!(*state, State::Running)
    }

    /// Whether the result is there (without waiting).
    pub fn finished(&self) -> bool {
        !matches!(*self.shared.state.lock().unwrap_or_else(|poison| poison.into_inner()), State::Running)
    }

    /// The failure, if the operation finished with one (the result stays).
    pub fn failure(&self) -> Option<Failure> {
        match &*self.shared.state.lock().unwrap_or_else(|poison| poison.into_inner()) {
            State::Done(Err(failure)) => Some(failure.clone()),
            _ => None,
        }
    }

    /// The result, once; None while running or after it was taken.
    pub fn take(&self) -> Option<Result<T, Failure>> {
        let mut state = self.shared.state.lock().unwrap_or_else(|poison| poison.into_inner());
        match std::mem::replace(&mut *state, State::Taken) {
            State::Done(result) => Some(result),
            other => {
                *state = other;
                None
            }
        }
    }

    /// Asks the operation to stop; it settles as cancelled soon after.
    pub fn cancel(&self) {
        self.shared.cancel.raise();
    }

    /// Blocks until finished, then takes the result (tests and tools).
    pub fn outcome(self) -> Result<T, Failure> {
        while !self.wait(Duration::from_millis(100)) {}
        self.take().expect("a finished operation has a result")
    }
}

impl<T> Drop for Op<T> {
    fn drop(&mut self) {
        self.shared.cancel.raise();
    }
}

/// The operation's own view of its cancellation request.
#[derive(Debug)]
pub struct OpSignal {
    signal: Arc<Signal>,
}

impl OpSignal {
    pub fn raised(&self) -> bool {
        self.signal.raised()
    }

    pub async fn wait(&self) {
        self.signal.wait().await;
    }
}
