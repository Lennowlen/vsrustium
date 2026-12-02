//! Android backend for GPUI.
//!
//! The renderer is shared with the other platforms (`gpui_wgpu`); what this crate
//! adds is the Android half of the `Platform` and `PlatformWindow` contracts:
//! the Activity lifecycle, the `ANativeWindow` surface, touch and keyboard input,
//! the input method connection, and the main-thread dispatcher.
//!
//! The implementation lives behind `cfg(target_os = "android")` so the crate stays
//! an empty, dependency-free library on the hosts that only cross-compile for it.

#[cfg(target_os = "android")]
mod android;

#[cfg(target_os = "android")]
pub use android::*;
