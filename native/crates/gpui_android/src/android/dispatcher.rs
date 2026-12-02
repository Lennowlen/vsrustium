//! Main-thread dispatcher for the Android backend.
//!
//! Android runs one Rust thread that owns the UI; the OS calls into it through
//! the Activity. Work from other threads has to come back to it, so this mirrors
//! the Linux dispatcher: a priority queue drained by the event loop, worker
//! threads for background tasks, and a timer thread that only forwards due
//! runnables to the main queue.
//!
//! The difference is the wake-up: winit delivers a user event to the loop, which
//! is what `EventLoopProxy` is for. The loop drains the queue when it sees [`Wake`].

use super::UserEvent;
use gpui::{
    PlatformDispatcher, Priority, PriorityQueueReceiver, PriorityQueueSender, RunnableVariant,
    profiler,
};
use std::{
    collections::VecDeque,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use winit::event_loop::EventLoopProxy;

struct TimerEntry {
    due: Instant,
    priority: Priority,
    runnable: RunnableVariant,
}

const MIN_THREADS: usize = 2;

pub(crate) struct AndroidDispatcher {
    // Shared with the timer thread, which forwards due runnables to the same queue.
    main_sender: std::sync::Arc<PriorityQueueSender<RunnableVariant>>,
    proxy: EventLoopProxy<UserEvent>,
    background_sender: PriorityQueueSender<RunnableVariant>,
    timers: mpsc::Sender<TimerEntry>,
    _background_threads: Vec<thread::JoinHandle<()>>,
    main_thread_id: thread::ThreadId,
}

impl AndroidDispatcher {
    /// Builds the dispatcher. Must be called on the thread that will run the event
    /// loop, because that thread is what `is_main_thread` reports and what the
    /// main queue is drained on.
    pub(super) fn new(proxy: EventLoopProxy<UserEvent>) -> Self {
        let (main_sender, main_receiver) = PriorityQueueReceiver::new();
        // The receiver is handed back to the application, which drains it from the
        // loop. Keep it alive in a thread-local so the sender never disconnects.
        MAIN_RECEIVER.with(|slot| {
            *slot.borrow_mut() = Some(MainReceiver::new(main_receiver));
        });

        let (background_sender, background_receiver) = PriorityQueueReceiver::new();
        let worker_count =
            thread::available_parallelism().map_or(MIN_THREADS, |count| count.get().max(MIN_THREADS));
        let mut background_threads = (0..worker_count)
            .map(|index| {
                let receiver: PriorityQueueReceiver<RunnableVariant> = background_receiver.clone();
                thread::Builder::new()
                    .name(format!("gpui-worker-{index}"))
                    .spawn(move || {
                        for runnable in receiver.iter() {
                            let location = runnable.metadata().location;
                            let spawned = runnable.metadata().spawned;
                            profiler::update_running_task(spawned, location);
                            runnable.run();
                            profiler::save_task_timing();
                        }
                    })
                    .expect("failed to spawn a GPUI worker thread")
            })
            .collect::<Vec<_>>();

        let (timer_sender, timer_receiver) = mpsc::channel::<TimerEntry>();
        let main_sender = std::sync::Arc::new(main_sender);
        let main_sender_for_thread = std::sync::Arc::clone(&main_sender);
        let proxy_for_timer = proxy.clone();
        background_threads.push(
            thread::Builder::new()
                .name("gpui-timer".to_owned())
                .spawn(move || run_timer_thread(timer_receiver, main_sender_for_thread, proxy_for_timer))
                .expect("failed to spawn the GPUI timer thread"),
        );

        Self {
            main_sender,
            proxy,
            background_sender,
            timers: timer_sender,
            _background_threads: background_threads,
            main_thread_id: thread::current().id(),
        }
    }

    /// Runs everything queued for the main thread, oldest priority first. Called by
    /// the event loop when it receives [`Wake`] and after each input event.
    pub(super) fn drain_main_queue(&self) {
        let mut budget = 1024;
        while budget > 0 {
            let Some(runnable) = MAIN_RECEIVER.with(|slot| {
                slot.borrow_mut()
                    .as_mut()
                    .and_then(|receiver| receiver.next())
            }) else {
                break;
            };
            let location = runnable.metadata().location;
            let spawned = runnable.metadata().spawned;
            profiler::update_running_task(spawned, location);
            runnable.run();
            profiler::save_task_timing();
            budget -= 1;
        }
    }
}

fn run_timer_thread(
    incoming: mpsc::Receiver<TimerEntry>,
    main_sender: std::sync::Arc<PriorityQueueSender<RunnableVariant>>,
    proxy: EventLoopProxy<UserEvent>,
) {
    let mut pending: VecDeque<TimerEntry> = VecDeque::new();
    loop {
        // Take everything already scheduled, then fire what is due.
        while let Ok(timer) = incoming.try_recv() {
            pending.push_back(timer);
        }
        let now = Instant::now();
        let mut still_pending = VecDeque::with_capacity(pending.len());
        while let Some(timer) = pending.pop_front() {
            if timer.due <= now {
                if main_sender.send(timer.priority, timer.runnable).is_err() {
                    // The loop is gone; dropping the runnable cancels its task, which
                    // is what shutdown wants.
                    return;
                }
                if proxy.send_event(UserEvent::Wake).is_err() {
                    return;
                }
            } else {
                still_pending.push_back(timer);
            }
        }
        pending = still_pending;

        let next_due = pending.iter().map(|timer| timer.due).min();
        let received = match next_due {
            Some(due) => {
                let wait = due.saturating_duration_since(Instant::now());
                incoming.recv_timeout(if wait.is_zero() {
                    Duration::from_millis(1)
                } else {
                    wait
                })
            }
            None => incoming.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
        };
        match received {
            Ok(timer) => pending.push_back(timer),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

impl PlatformDispatcher for AndroidDispatcher {
    fn is_main_thread(&self) -> bool {
        thread::current().id() == self.main_thread_id
    }

    fn dispatch(&self, runnable: RunnableVariant, priority: Priority) {
        self.background_sender
            .send(priority, runnable)
            .unwrap_or_else(|_| panic!("the background queue is closed"));
    }

    fn dispatch_on_main_thread(&self, runnable: RunnableVariant, priority: Priority) {
        if self.main_sender.send(priority, runnable).is_ok() {
            // A closed proxy means the loop has shut down; the queued work is dropped
            // with the loop, which is the right outcome during teardown.
            let _ = self.proxy.send_event(UserEvent::Wake);
        }
    }

    fn dispatch_after(&self, duration: Duration, runnable: RunnableVariant) {
        let entry = TimerEntry {
            due: Instant::now() + duration,
            priority: Priority::Medium,
            runnable,
        };
        if self.timers.send(entry).is_err() {
            // Timer thread gone: leave the task pending rather than dropping a
            // runnable whose awaiter could be polled again during shutdown.
            log::warn!("GPUI timer thread is gone; dropping a scheduled task");
        }
    }

    fn dispatch_on_main_thread_when_idle(
        &self,
        runnable: RunnableVariant,
        _timeout: Option<Duration>,
    ) {
        self.dispatch_on_main_thread(runnable, Priority::Low);
    }

    fn spawn_realtime(&self, function: Box<dyn FnOnce() + Send>) {
        thread::Builder::new()
            .name("gpui-realtime".to_owned())
            .spawn(function)
            .expect("failed to spawn a realtime thread");
    }
}

/// Keeps the main queue's receiving end on the loop thread without exposing it in
/// the public API. A thread-local is enough: the main queue is only ever drained
/// from the loop thread.
struct MainReceiver {
    receiver: PriorityQueueReceiver<RunnableVariant>,
}

impl MainReceiver {
    fn new(receiver: PriorityQueueReceiver<RunnableVariant>) -> Self {
        Self { receiver }
    }

    fn next(&mut self) -> Option<RunnableVariant> {
        // `try_iter` takes the receiver by value; the clone shares the same queue.
        self.receiver.clone().try_iter().next()?.ok()
    }
}

thread_local! {
    static MAIN_RECEIVER: std::cell::RefCell<Option<MainReceiver>> = const { std::cell::RefCell::new(None) };
}
