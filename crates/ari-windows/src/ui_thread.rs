//! Ari's main loop on Windows: tasks on the UI thread, run by a window that
//! never shows. WinUI has no call for this that works with no window of Ari's
//! open, and a message reaches a window from any thread.

use std::cell::RefCell;
use std::io;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::task::{Context, Poll, Wake, Waker};

use futures_util::StreamExt;
use futures_util::future::LocalBoxFuture;
use futures_util::stream::FuturesUnordered;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, HWND_MESSAGE, PostMessageW, RegisterClassW, WM_APP, WNDCLASSW,
};
use windows_sys::core::PCWSTR;
use windows_sys::w;

/// What the window is found by when Ari is started again.
pub const CLASS: PCWSTR = w!("dev.heyari.Ari");
/// Show Ari's window: it was started again.
pub const SHOW: u32 = WM_APP + 1;
/// Tasks are ready to go on.
const RUN: u32 = WM_APP + 2;

type Task = LocalBoxFuture<'static, ()>;

static WINDOW: AtomicIsize = AtomicIsize::new(0);
/// A [`RUN`] is on its way, so another would do nothing more.
static WOKEN: AtomicBool = AtomicBool::new(false);

thread_local! {
    static TASKS: RefCell<FuturesUnordered<Task>> = RefCell::default();
    /// Those yet to start. Apart, since a task may start another.
    static ADDED: RefCell<Vec<Task>> = const { RefCell::new(Vec::new()) };
    static ON_SHOW: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
}

/// Make the window, on the thread that is to run the tasks. They start once
/// that thread handles messages.
#[allow(unsafe_code)]
pub fn start() -> io::Result<()> {
    // SAFETY: the class name and `receive` live as long as the program, and
    // the rest of the class may be zero.
    let window = unsafe {
        let program = GetModuleHandleW(std::ptr::null());
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(receive),
            hInstance: program,
            lpszClassName: CLASS,
            ..std::mem::zeroed()
        });
        CreateWindowExW(
            0,
            CLASS,
            std::ptr::null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            program,
            std::ptr::null(),
        )
    };
    if window.is_null() {
        return Err(io::Error::last_os_error());
    }
    WINDOW.store(window as isize, Ordering::Release);
    Ok(())
}

/// The window that never shows, for the calls that need one of Ari's.
pub fn window() -> HWND {
    WINDOW.load(Ordering::Acquire) as HWND
}

/// Run `task` on the UI thread, which calls this, to its end.
pub fn spawn(task: Task) {
    ADDED.with_borrow_mut(|added| added.push(task));
    wake();
}

/// Call `show` when Ari is started again.
pub fn on_show(show: impl Fn() + 'static) {
    ON_SHOW.set(Some(Rc::new(show)));
}

#[allow(unsafe_code)]
fn wake() {
    if !WOKEN.swap(true, Ordering::AcqRel) {
        // SAFETY: posting takes nothing but the window, which lasts as long
        // as the program.
        unsafe { PostMessageW(window(), RUN, 0, 0) };
    }
}

struct Woken;

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        wake();
    }
}

/// Take every task that can go on as far as it goes.
fn run() {
    WOKEN.store(false, Ordering::Release);
    TASKS.with(|tasks| {
        // Held when a task is itself handling messages, such as while Windows
        // opens a link. The call it's in goes on with the rest.
        let Ok(mut tasks) = tasks.try_borrow_mut() else {
            return;
        };
        let waker = Waker::from(Arc::new(Woken));
        let mut context = Context::from_waker(&waker);
        loop {
            tasks.extend(ADDED.take());
            if let Poll::Ready(Some(())) = tasks.poll_next_unpin(&mut context) {
                continue;
            }
            if ADDED.with_borrow(Vec::is_empty) {
                return;
            }
        }
    });
}

#[allow(unsafe_code)]
unsafe extern "system" fn receive(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        RUN => run(),
        SHOW => {
            // Not borrowed while it runs.
            let show = ON_SHOW.with_borrow(Clone::clone);
            if let Some(show) = show {
                show();
            }
        }
        // SAFETY: passed on as it came.
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    0
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::time::{Duration, Instant};

    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
    };

    use super::*;

    /// Handle messages until `done`.
    #[allow(unsafe_code)]
    fn handle_messages(done: impl Fn() -> bool) {
        let started = Instant::now();
        while !done() {
            assert!(started.elapsed() < Duration::from_secs(10), "timed out");
            // SAFETY: the message is written before it's read.
            unsafe {
                let mut message: MSG = std::mem::zeroed();
                while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&message);
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// One test, since the window is one for the whole program.
    #[test]
    fn tasks_run_wait_for_other_threads_and_start_tasks_of_their_own() {
        start().unwrap();
        let steps = Rc::new(Cell::new(0));
        let (send, answer) = tokio::sync::oneshot::channel();
        let (counting, inner) = (steps.clone(), steps.clone());
        spawn(Box::pin(async move {
            let by: i32 = answer.await.unwrap();
            counting.set(counting.get() + by);
            spawn(Box::pin(async move { inner.set(inner.get() + 100) }));
        }));
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            send.send(1).unwrap();
        });
        handle_messages(|| steps.get() == 101);
    }
}
