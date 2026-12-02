//! Android backend internals, mirroring the crate layout of `gpui_ios`.

mod application;
mod dispatcher;
mod events;
mod display;
mod platform;
mod window;

use std::cell::{Cell, RefCell};

pub use application::register_android_app;
/// The Activity handle winit hands to ndroid_main.
pub use winit::platform::android::activity::AndroidApp;
pub(crate) use dispatcher::AndroidDispatcher;
pub(crate) use display::AndroidDisplay;
pub(crate) use window::AndroidWindow;
pub use platform::AndroidPlatform;

/// Events this backend posts to its own event loop.
#[derive(Clone, Copy, Debug)]
pub(crate) enum UserEvent {
    /// Drain the main queue and any due timers.
    Wake,
    /// Leave the loop; the Activity is finishing.
    Exit,
}

/// A callback that the OS may replace or withdraw while it is being dispatched.
///
/// The generation counter keeps a callback that replaces itself from being
/// resurrected when the outer call returns.
pub(crate) struct CallbackSlot<T> {
    value: RefCell<Option<T>>,
    generation: Cell<u64>,
}

impl<T> Default for CallbackSlot<T> {
    fn default() -> Self {
        Self {
            value: RefCell::new(None),
            generation: Cell::new(0),
        }
    }
}

impl<T> CallbackSlot<T> {
    pub(crate) fn set(&self, value: T) {
        self.generation.set(self.generation.get().wrapping_add(1));
        drop(self.value.replace(Some(value)));
    }

    #[allow(dead_code)] // consumed by the window layer
    pub(crate) fn take(&self) -> Option<T> {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.value.borrow_mut().take()
    }

    pub(crate) fn with<R>(&self, callback: impl FnOnce(&mut T) -> R) -> Option<R> {
        let mut value = self.value.borrow_mut().take()?;
        let generation = self.generation.get();
        let result = callback(&mut value);
        if self.generation.get() == generation {
            drop(self.value.replace(Some(value)));
        }
        Some(result)
    }

    #[allow(dead_code)] // consumed by the window layer
    pub(crate) fn is_set(&self) -> bool {
        self.value.borrow().is_some()
    }
}

/// Returns the Android platform implementation.
///
/// `headless` is ignored for now: the backend always drives a window, and the
/// offscreen path arrives with the screenshot tooling.
pub fn current_platform(_headless: bool) -> std::rc::Rc<dyn gpui::Platform> {
    let platform = std::rc::Rc::new(AndroidPlatform::new());
    // `Platform::run` receives `&self`, so the loop needs a way back to the
    // allocation that owns it.
    CURRENT_PLATFORM.with(|slot| *slot.borrow_mut() = Some(std::rc::Rc::downgrade(&platform)));
    platform
}

thread_local! {
    static CURRENT_PLATFORM: RefCell<Option<std::rc::Weak<AndroidPlatform>>> =
        const { RefCell::new(None) };
}

pub(crate) fn current_platform_weak() -> Option<std::rc::Rc<AndroidPlatform>> {
    CURRENT_PLATFORM.with(|slot| slot.borrow().as_ref().and_then(std::rc::Weak::upgrade))
}
