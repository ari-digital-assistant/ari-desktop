//! The app's main loop, on whichever toolkit runs it: tasks and timers there,
//! and slow calls on threads of their own. The app starts it inside a Tokio
//! runtime, which keeps the time.

use std::rc::Rc;
use std::time::Duration;

use futures_util::future::{AbortHandle, Abortable, LocalBoxFuture};
use tokio::sync::oneshot;

type Spawn = dyn Fn(LocalBoxFuture<'static, ()>);

#[derive(Clone)]
pub struct MainLoop(Rc<Spawn>);

impl MainLoop {
    /// `spawn` runs a task on the main loop to its end.
    pub fn new(spawn: impl Fn(LocalBoxFuture<'static, ()>) + 'static) -> Self {
        Self(Rc::new(spawn))
    }

    pub fn spawn(&self, task: impl Future<Output = ()> + 'static) {
        (self.0)(Box::pin(task));
    }

    /// Call `call` after `wait`, unless the timer is dropped first.
    pub fn after(&self, wait: Duration, call: impl FnOnce() + 'static) -> Timer {
        let (stop, stopped) = AbortHandle::new_pair();
        let task = Abortable::new(
            async move {
                tokio::time::sleep(wait).await;
                call();
            },
            stopped,
        );
        self.spawn(async move {
            // Only fails when the timer was dropped, which is what stops it.
            let _ = task.await;
        });
        Timer(stop)
    }

    /// Call `call` every `wait` for as long as the app runs, the first time
    /// after `first`.
    pub fn every(&self, first: Duration, wait: Duration, mut call: impl FnMut() + 'static) {
        self.spawn(async move {
            tokio::time::sleep(first).await;
            loop {
                call();
                tokio::time::sleep(wait).await;
            }
        });
    }
}

/// A call to come. Dropping it stops the call.
#[must_use]
pub struct Timer(AbortHandle);

impl Drop for Timer {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Run `call` off the main loop. What comes back is its answer, or an error
/// if it panicked. It runs to the end whether or not that's waited for.
pub fn background<T: Send + 'static>(
    call: impl FnOnce() -> T + Send + 'static,
) -> oneshot::Receiver<T> {
    let (done, answer) = oneshot::channel();
    std::thread::spawn(move || {
        let _ = done.send(call());
    });
    answer
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    /// Run `test` on a main loop of its own.
    fn run(test: impl AsyncFnOnce(MainLoop)) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let main_loop = MainLoop::new(|task| {
            tokio::task::spawn_local(task);
        });
        tokio::task::LocalSet::new().block_on(&runtime, test(main_loop));
    }

    #[test]
    fn a_timer_calls_once_unless_its_dropped() {
        run(async |main_loop| {
            let calls = Rc::new(Cell::new(0));
            let count = |by: u32| {
                let calls = calls.clone();
                move || calls.set(calls.get() + by)
            };
            let _kept = main_loop.after(Duration::from_millis(5), count(1));
            drop(main_loop.after(Duration::from_millis(5), count(100)));
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert_eq!(calls.get(), 1);
        });
    }

    #[test]
    fn a_repeated_call_keeps_coming() {
        run(async |main_loop| {
            let calls = Rc::new(Cell::new(0));
            let counting = calls.clone();
            main_loop.every(Duration::ZERO, Duration::from_millis(5), move || {
                counting.set(counting.get() + 1);
            });
            tokio::time::timeout(Duration::from_secs(10), async {
                while calls.get() < 3 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
        });
    }

    #[test]
    fn a_background_call_answers_and_a_panic_is_an_error() {
        run(async |_| {
            assert_eq!(background(|| 12 * 7).await, Ok(84));
            assert!(
                background(|| -> u32 { panic!("on purpose") })
                    .await
                    .is_err()
            );
        });
    }
}
