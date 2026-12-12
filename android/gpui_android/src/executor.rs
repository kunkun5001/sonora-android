//! Executors and the UI-thread pump.
//!
//! Android's UI thread belongs to Java. Blocking it in a native `ALooper_pollOnce` loop would
//! stop `Handler` messages and lifecycle callbacks, so this backend does the opposite: the
//! platform returns from `run`, and Kotlin posts a drain callback whenever a foreground task
//! is ready. Rendering is paced separately by the Activity's `Choreographer` post.
//!
//! The dispatcher itself is deliberately small:
//!
//! - background tasks run on a worker pool,
//! - foreground tasks are queued in a priority queue and drained on the UI thread,
//! - timers run on one timer thread, then wake the UI thread as needed,
//! - every cross-thread enqueue calls `SonoraBridge.postDrain()`, which coalesces posts.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use gpui::{
    BackgroundExecutor, ForegroundExecutor, PlatformDispatcher, Priority, RunnableVariant,
};

/// Minimal priority queue: gpui only re-exports its own on Windows/Linux/Wasm, so Android
/// carries this small equivalent (three FIFO lanes, blocking receive for workers).
mod queue {
    use std::collections::VecDeque;
    use std::sync::{Arc, Condvar, Mutex};

    use gpui::Priority;

    struct State<T> {
        lanes: [VecDeque<T>; 3],
        senders: usize,
        receivers: usize,
    }

    struct Shared<T> {
        state: Mutex<State<T>>,
        ready: Condvar,
    }

    pub struct PriorityQueueSender<T> {
        shared: Arc<Shared<T>>,
    }

    pub struct PriorityQueueReceiver<T> {
        shared: Arc<Shared<T>>,
    }

    fn lane(priority: Priority) -> usize {
        match priority {
            Priority::RealtimeAudio | Priority::High => 0,
            Priority::Medium => 1,
            Priority::Low => 2,
        }
    }

    impl<T> PriorityQueueReceiver<T> {
        pub fn new() -> (PriorityQueueSender<T>, Self) {
            let shared = Arc::new(Shared {
                state: Mutex::new(State {
                    lanes: [VecDeque::new(), VecDeque::new(), VecDeque::new()],
                    senders: 1,
                    receivers: 1,
                }),
                ready: Condvar::new(),
            });
            (
                PriorityQueueSender {
                    shared: shared.clone(),
                },
                Self { shared },
            )
        }

        fn pop_locked(state: &mut State<T>) -> Option<T> {
            state.lanes.iter_mut().find_map(|lane| lane.pop_front())
        }

        pub fn try_pop(&mut self) -> Result<Option<T>, ()> {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            Ok(Self::pop_locked(&mut state))
        }

        pub fn iter(&self) -> impl Iterator<Item = T> + '_ {
            std::iter::from_fn(move || {
                let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if let Some(item) = Self::pop_locked(&mut state) {
                        return Some(item);
                    }
                    if state.senders == 0 {
                        return None;
                    }
                    state = self
                        .shared
                        .ready
                        .wait(state)
                        .unwrap_or_else(|e| e.into_inner());
                }
            })
        }
    }

    impl<T> Clone for PriorityQueueReceiver<T> {
        fn clone(&self) -> Self {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state.receivers += 1;
            Self {
                shared: self.shared.clone(),
            }
        }
    }

    impl<T> Drop for PriorityQueueReceiver<T> {
        fn drop(&mut self) {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state.receivers -= 1;
        }
    }

    impl<T> PriorityQueueSender<T> {
        pub fn send(&self, priority: Priority, item: T) -> Result<(), T> {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.receivers == 0 {
                return Err(item);
            }
            state.lanes[lane(priority)].push_back(item);
            drop(state);
            self.shared.ready.notify_one();
            Ok(())
        }
    }

    impl<T> Drop for PriorityQueueSender<T> {
        fn drop(&mut self) {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state.senders -= 1;
            drop(state);
            self.shared.ready.notify_all();
        }
    }
}

use queue::{PriorityQueueReceiver, PriorityQueueSender};

const MIN_THREADS: usize = 2;

thread_local! {
    /// Receiver for this process's foreground queue. Set once, on the UI thread, by
    /// [`AndroidExecutors::new`].
    static MAIN_QUEUE: RefCell<Option<Arc<MainQueue>>> = const { RefCell::new(None) };
}

struct MainQueue {
    receiver: std::sync::Mutex<PriorityQueueReceiver<RunnableVariant>>,
}

impl MainQueue {
    /// Runs every task that is already queued, in priority order. Tasks queued *by* those
    /// tasks are picked up on the next wake, so one runaway task cannot starve the UI thread.
    fn drain(&self) {
        for _ in 0..MAX_TASKS_PER_DRAIN {
            let runnable = {
                let mut receiver = self.receiver.lock().unwrap_or_else(|e| e.into_inner());
                match receiver.try_pop() {
                    Ok(Some(runnable)) => runnable,
                    Ok(None) | Err(_) => break,
                }
            };
            runnable.run();
        }
    }
}

const MAX_TASKS_PER_DRAIN: usize = 256;

pub struct AndroidExecutors {
    background: BackgroundExecutor,
    foreground: ForegroundExecutor,
}

impl AndroidExecutors {
    pub fn new() -> anyhow::Result<Self> {
        let (main_sender, main_receiver) = PriorityQueueReceiver::new();
        let main_queue = Arc::new(MainQueue {
            receiver: std::sync::Mutex::new(main_receiver),
        });
        MAIN_QUEUE.with(|queue| {
            *queue.borrow_mut() = Some(main_queue);
        });

        let (background_sender, background_receiver) = PriorityQueueReceiver::new();
        let worker_count = thread::available_parallelism()
            .map_or(MIN_THREADS, |count| count.get().max(MIN_THREADS));
        for index in 0..worker_count {
            let receiver: PriorityQueueReceiver<RunnableVariant> = background_receiver.clone();
            thread::Builder::new()
                .name(format!("gpui-android-worker-{index}"))
                .spawn(move || {
                    for runnable in receiver.iter() {
                        runnable.run();
                    }
                })
                .expect("failed to spawn Android background worker");
        }
        drop(background_receiver);

        let dispatcher = Arc::new(AndroidDispatcher {
            main_sender,
            background_sender,
            timers: TimerQueue::new().expect("failed to spawn Android timer thread"),
            main_thread: thread::current().id(),
            wake: Arc::new(|| crate::java::post_drain()),
        });

        Ok(Self {
            background: BackgroundExecutor::new(dispatcher.clone()),
            foreground: ForegroundExecutor::new(dispatcher),
        })
    }

    pub fn background(&self) -> BackgroundExecutor {
        self.background.clone()
    }

    pub fn foreground(&self) -> ForegroundExecutor {
        self.foreground.clone()
    }
}

/// Drains foreground tasks queued for the UI thread. Called from Kotlin's main `Handler`.
pub fn drain_main_thread() {
    MAIN_QUEUE.with(|queue| {
        let queue = queue.borrow();
        if let Some(queue) = queue.as_ref() {
            queue.drain();
        }
    });
}

/// The Android UI thread is pumped by Java; there is no native loop to run.
pub fn run_looper() {}

/// Wakes the UI thread without blocking. Safe from any thread.
pub fn wake_main_loop(_handle: gpui::AnyWindowHandle) {
    crate::java::post_drain();
}

struct AndroidDispatcher {
    main_sender: PriorityQueueSender<RunnableVariant>,
    background_sender: PriorityQueueSender<RunnableVariant>,
    timers: TimerQueue,
    main_thread: thread::ThreadId,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl PlatformDispatcher for AndroidDispatcher {
    fn is_main_thread(&self) -> bool {
        thread::current().id() == self.main_thread
    }

    fn dispatch(&self, runnable: RunnableVariant, priority: Priority) {
        self.background_sender
            .send(priority, runnable)
            .unwrap_or_else(|_| panic!("Android background workers stopped"));
    }

    fn dispatch_on_main_thread(&self, runnable: RunnableVariant, priority: Priority) {
        if self.main_sender.send(priority, runnable).is_err() {
            // The queue is gone during teardown. A runnable may wrap a !Send future, so
            // leaking it is safer than dropping it on the wrong thread.
            log::warn!("foreground task dropped during Android teardown");
            return;
        }
        (self.wake)();
    }

    fn dispatch_after(&self, duration: Duration, runnable: RunnableVariant) {
        self.timers.push(duration, runnable);
    }

    fn spawn_realtime(&self, f: Box<dyn FnOnce() + Send>) {
        thread::Builder::new()
            .name("gpui-android-realtime".to_owned())
            .spawn(f)
            .expect("failed to spawn Android realtime thread");
    }
}

struct TimerQueue {
    sender: mpsc::Sender<TimerEntry>,
}

struct TimerEntry {
    due: Instant,
    runnable: RunnableVariant,
}

impl TimerQueue {
    fn new() -> std::io::Result<Self> {
        let (sender, receiver) = mpsc::channel::<TimerEntry>();
        thread::Builder::new()
            .name("gpui-android-timer".to_owned())
            .spawn(move || {
                let mut pending: Vec<TimerEntry> = Vec::new();
                loop {
                    while let Some(index) = next_due(&pending, Instant::now()) {
                        let entry = pending.swap_remove(index);
                        entry.runnable.run();
                    }

                    let timeout = pending
                        .iter()
                        .map(|entry| entry.due.saturating_duration_since(Instant::now()))
                        .min()
                        .unwrap_or(Duration::from_secs(60 * 60));
                    match receiver.recv_timeout(timeout) {
                        Ok(entry) => pending.push(entry),
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                }
            })?;
        Ok(Self { sender })
    }

    fn push(&self, duration: Duration, runnable: RunnableVariant) {
        let entry = TimerEntry {
            due: Instant::now() + duration,
            runnable,
        };
        // A disconnected timer thread means the app is shutting down. Let the runnable drop:
        // timer callbacks are scheduled by the executor and tolerate cancellation.
        let _ = self.sender.send(entry);
    }
}

fn next_due(pending: &[TimerEntry], now: Instant) -> Option<usize> {
    pending
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.due <= now)
        .min_by_key(|(_, entry)| entry.due)
        .map(|(index, _)| index)
}
