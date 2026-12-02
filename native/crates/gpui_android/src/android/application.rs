//! The Android application loop.
//!
//! Android does not hand the app a `main`: the system gives an `AndroidApp`
//! handle to the `android_main` symbol, and the Activity lifecycle then drives
//! everything. This module stores that handle, builds the winit loop with it, and
//! forwards lifecycle and input to GPUI.

use super::{AndroidPlatform, UserEvent};
use gpui::AppLifecyclePhase;
use std::{
    cell::RefCell,
    rc::Rc,
};
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    platform::android::activity::AndroidApp,
    window::WindowId,
};

thread_local! {
    /// The Activity handle, handed to us by the `android_main` entry point.
    static ANDROID_APP: RefCell<Option<AndroidApp>> = const { RefCell::new(None) };
    /// The loop currently delivering a callback. winit only allows window creation
    /// while a callback is running, and GPUI opens windows from inside those
    /// callbacks, so the handler points at the live loop for their duration.
    static ACTIVE_LOOP: std::cell::Cell<*const ActiveEventLoop> =
        const { std::cell::Cell::new(std::ptr::null()) };
    /// The loop is built once, on the thread that owns the UI. `run` takes it out.
    static EVENT_LOOP: RefCell<Option<EventLoop<UserEvent>>> = const { RefCell::new(None) };
}

/// Registers the Activity handle. The application crate calls this from its
/// `android_main` before starting GPUI.
pub fn register_android_app(app: AndroidApp) {
    ANDROID_APP.with(|slot| *slot.borrow_mut() = Some(app));
}

pub(crate) fn take_android_app() -> Option<AndroidApp> {
    ANDROID_APP.with(|slot| slot.borrow_mut().take())
}

/// Exposes the live loop for the duration of one handler callback.
struct LoopGuard;

impl Drop for LoopGuard {
    fn drop(&mut self) {
        ACTIVE_LOOP.with(|slot| slot.set(std::ptr::null()));
    }
}

fn enter(active: &ActiveEventLoop) -> LoopGuard {
    ACTIVE_LOOP.with(|slot| slot.set(active as *const ActiveEventLoop));
    LoopGuard
}

/// Creates a window through the loop that is delivering the current callback.
///
/// # Safety
///
/// Only called from inside a handler callback, where `ACTIVE_LOOP` points at a live
/// `ActiveEventLoop` that outlives the call.
pub(crate) fn create_window(
    attributes: winit::window::WindowAttributes,
) -> Option<std::sync::Arc<winit::window::Window>> {
    let pointer = ACTIVE_LOOP.with(|slot| slot.get());
    if pointer.is_null() {
        log::error!("open_window must be called from an event-loop callback");
        return None;
    }
    // SAFETY: see the doc comment. The pointer is cleared when the callback returns.
    let active = unsafe { &*pointer };
    match active.create_window(attributes) {
        Ok(window) => Some(std::sync::Arc::new(window)),
        Err(error) => {
            log::error!("could not create the Android window: {error}");
            None
        }
    }
}

/// Builds the event loop. Called by `AndroidPlatform::new`, which runs on the UI
/// thread before GPUI asks the platform to `run`.
pub(crate) fn build_event_loop() -> winit::event_loop::EventLoopBuilder<UserEvent> {
    EventLoop::<UserEvent>::with_user_event()
}

pub(crate) fn install_event_loop(loop_: EventLoop<UserEvent>) {
    EVENT_LOOP.with(|slot| *slot.borrow_mut() = Some(loop_));
}

struct Handler {
    platform: Rc<AndroidPlatform>,
    launch: Option<Box<dyn FnOnce()>>,
}

impl ApplicationHandler<UserEvent> for Handler {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let _guard = enter(event_loop);
        if let Some(launch) = self.launch.take() {
            launch();
        }
        self.platform.notify_lifecycle(AppLifecyclePhase::Foreground);
    }

    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        self.platform.notify_lifecycle(AppLifecyclePhase::Background);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        let _guard = enter(event_loop);
        match event {
            UserEvent::Wake => self.platform.drain_main_queue(),
            UserEvent::Exit => event_loop.exit(),
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let _guard = enter(event_loop);
        self.platform.dispatch_window_event(window_id, event);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let _guard = enter(event_loop);
        // Anything queued while the loop was idle runs before it parks again.
        self.platform.drain_main_queue();
    }
}

/// Runs the loop until the Activity finishes. Called from `Platform::run`.
pub(crate) fn run(platform: Rc<AndroidPlatform>, on_finish_launching: Box<dyn FnOnce()>) {
    let Some(event_loop) = EVENT_LOOP.with(|slot| slot.borrow_mut().take()) else {
        log::error!("the Android event loop was not built before run()");
        return;
    };
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut handler = Handler {
        platform,
        launch: Some(on_finish_launching),
    };
    if let Err(error) = event_loop.run_app(&mut handler) {
        log::error!("the Android event loop stopped with an error: {error}");
    }
}
