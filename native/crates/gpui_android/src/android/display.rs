//! Display handling for Android.
//!
//! Android does not expose several monitors to an app the way a desktop does: the
//! Activity is bound to one display, and the physical metrics arrive with the
//! surface. So there is exactly one `AndroidDisplay`, whose bounds and scale are
//! published by the window once the surface exists.

use anyhow::Result;
use gpui::{Bounds, DisplayId, Pixels, PlatformDisplay, px, size};
use std::{
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};
use uuid::Uuid;

/// The window's current drawable size in device pixels, published by the window so
/// the display can answer `bounds` without reaching into winit from another thread.
static PHYSICAL_WIDTH: AtomicU32 = AtomicU32::new(0);
static PHYSICAL_HEIGHT: AtomicU32 = AtomicU32::new(0);
/// Scale factor in thousandths, so it fits an atomic without a lock.
static SCALE_MILLI: AtomicU32 = AtomicU32::new(1000);

pub(crate) fn set_surface_metrics(width: u32, height: u32, scale: f32) {
    PHYSICAL_WIDTH.store(width, Ordering::Relaxed);
    PHYSICAL_HEIGHT.store(height, Ordering::Relaxed);
    SCALE_MILLI.store((scale * 1000.0).round() as u32, Ordering::Relaxed);
}

pub(crate) fn surface_metrics() -> (u32, u32, f32) {
    (
        PHYSICAL_WIDTH.load(Ordering::Relaxed),
        PHYSICAL_HEIGHT.load(Ordering::Relaxed),
        SCALE_MILLI.load(Ordering::Relaxed) as f32 / 1000.0,
    )
}

/// The single display an Android app draws to.
#[derive(Debug)]
pub(crate) struct AndroidDisplay;

impl PlatformDisplay for AndroidDisplay {
    fn id(&self) -> DisplayId {
        // One Activity is bound to one display; a constant id is accurate here.
        DisplayId::new(0)
    }

    fn uuid(&self) -> Result<Uuid> {
        // Not a persistent device identifier: it only has to be stable for this
        // process, which window layout restoration needs.
        Ok(Uuid::new_v5(&Uuid::NAMESPACE_OID, b"gpui-android-display-0"))
    }

    fn bounds(&self) -> Bounds<Pixels> {
        let (width, height, scale) = surface_metrics();
        let scale = if scale <= 0.0 { 1.0 } else { scale };
        Bounds {
            origin: Default::default(),
            size: size(
                px(width as f32 / scale),
                px(height as f32 / scale),
            ),
        }
    }

    fn visible_bounds(&self) -> Bounds<Pixels> {
        // The Activity's display is the whole window; the status bar and cutouts are
        // handled by the window insets, not by a smaller display.
        self.bounds()
    }

    fn refresh_interval(&self) -> Option<Duration> {
        None
    }
}

impl AndroidDisplay {
    /// The Activity display's scale factor, published with the surface metrics.
    #[allow(dead_code)] // consumed by the window layer
    pub(crate) fn scale_factor(&self) -> f32 {
        let (_, _, scale) = surface_metrics();
        if scale <= 0.0 { 1.0 } else { scale }
    }
}
