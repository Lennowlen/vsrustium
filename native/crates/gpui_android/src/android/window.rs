//! The Android window: a winit `Window` plus the shared `WgpuRenderer`.
//!
//! The renderer is the same one the Linux backend uses, so nothing here decides how
//! pixels are produced: this file owns the surface, the geometry GPUI asks about,
//! and the callbacks that carry platform events into GPUI.
//!
//! Android's own lifecycle is the part that has no desktop counterpart. The surface
//! is destroyed when the app goes to the background and comes back with a different
//! size, so the renderer is dropped and rebuilt around it.

use gpui::{
    AnyWindowHandle, Bounds, Capslock, Decorations, GpuSpecs, Modifiers, PlatformDisplay,
    PlatformInput, PlatformInputHandler, PlatformWindow, Point, PromptButton, PromptLevel,
    RequestFrameOptions, Scene, Size, WindowAppearance, WindowBackgroundAppearance, WindowBounds,
    WindowControlArea, WindowControls, WindowInsets, WindowVisibility, px, size,
};
use futures::channel::oneshot;
use gpui_wgpu::{GpuContext, WgpuRenderer, WgpuSurfaceConfig};
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, WindowHandle,
};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::Arc,
};
use winit::{
    dpi::{PhysicalPosition, PhysicalSize},
    window::Window,
};

/// A window handle the renderer can hold.
///
/// `WgpuRenderer::new` needs `Clone + Send + Sync + 'static`; a raw `&Window` does not
/// qualify, and an `Arc` of one keeps the surface's window alive for as long as the
/// renderer exists, which is what the safety contract requires.
#[derive(Clone, Debug)]
pub(crate) struct RendererWindow(pub(crate) Arc<Window>);

impl HasWindowHandle for RendererWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        HasWindowHandle::window_handle(&*self.0)
    }
}

impl HasDisplayHandle for RendererWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        HasDisplayHandle::display_handle(&*self.0)
    }
}

struct AndroidWindowState {
    renderer: Option<WgpuRenderer>,
    bounds: Bounds<gpui::Pixels>,
    content_size: Size<gpui::Pixels>,
    scale_factor: f32,
    appearance: WindowAppearance,
    active: bool,
    hovered: bool,
    visibility: WindowVisibility,
    fullscreen: bool,
    background_appearance: WindowBackgroundAppearance,
    mouse_position: Point<gpui::Pixels>,
    modifiers: Modifiers,
    capslock: Capslock,
    input_handler: Option<PlatformInputHandler>,
}

struct AndroidWindowInner {
    handle: AnyWindowHandle,
    window: Arc<Window>,
    gpu_context: GpuContext,
    state: RefCell<AndroidWindowState>,
    on_input: RefCell<Option<Box<dyn FnMut(PlatformInput) -> gpui::DispatchEventResult>>>,
    on_request_frame: RefCell<Option<Box<dyn FnMut(RequestFrameOptions)>>>,
    on_resize: RefCell<Option<Box<dyn FnMut(Size<gpui::Pixels>, f32)>>>,
    on_active_status_change: RefCell<Option<Box<dyn FnMut(bool)>>>,
    on_visibility_change: RefCell<Option<Box<dyn FnMut(WindowVisibility)>>>,
    on_hover_status_change: RefCell<Option<Box<dyn FnMut(bool)>>>,
    on_moved: RefCell<Option<Box<dyn FnMut()>>>,
    on_display_changed: RefCell<Option<Box<dyn FnMut()>>>,
    on_should_close: RefCell<Option<Box<dyn FnMut() -> bool>>>,
    on_close: RefCell<Option<Box<dyn FnOnce()>>>,
    on_appearance_changed: RefCell<Option<Box<dyn FnMut()>>>,
    on_button_layout_changed: RefCell<Option<Box<dyn FnMut()>>>,
    on_insets_changed: RefCell<Option<Box<dyn FnMut(WindowInsets)>>>,
    on_back: RefCell<Option<Box<dyn FnMut()>>>,
    back_enabled: RefCell<bool>,
    hit_test_window_control: RefCell<Option<Box<dyn FnMut() -> Option<WindowControlArea>>>>,
}

impl AndroidWindowInner {
    pub(crate) fn new(
        handle: AnyWindowHandle,
        window: Arc<Window>,
        gpu_context: GpuContext,
        bounds: Bounds<gpui::Pixels>,
        scale_factor: f32,
        appearance: WindowAppearance,
    ) -> anyhow::Result<Self> {
        let content_size = bounds.size;
        let renderer_window = RendererWindow(window.clone());
        let config = WgpuSurfaceConfig {
            size: device_size(&window),
            // The workbench paints its own background; a transparent surface on
            // Android buys nothing and costs a compositing pass.
            transparent: false,
            // Mobile prefers triple buffering: it keeps `get_current_texture` from
            // blocking while the Activity is being reconfigured.
            preferred_present_mode: Some(gpui_wgpu::wgpu::PresentMode::Mailbox),
        };
        let mut renderer = WgpuRenderer::new(gpu_context.clone(), &renderer_window, config, None)?;
        renderer.set_subpixel_layout(false);

        Ok(Self {
            handle,
            window,
            gpu_context,
            state: RefCell::new(AndroidWindowState {
                renderer: Some(renderer),
                bounds,
                content_size,
                scale_factor,
                appearance,
                active: true,
                hovered: false,
                visibility: WindowVisibility::Visible,
                fullscreen: false,
                background_appearance: WindowBackgroundAppearance::Opaque,
                mouse_position: Point::default(),
                modifiers: Modifiers::default(),
                capslock: Capslock::default(),
                input_handler: None,
            }),
            on_input: RefCell::new(None),
            on_request_frame: RefCell::new(None),
            on_resize: RefCell::new(None),
            on_active_status_change: RefCell::new(None),
            on_visibility_change: RefCell::new(None),
            on_hover_status_change: RefCell::new(None),
            on_moved: RefCell::new(None),
            on_display_changed: RefCell::new(None),
            on_should_close: RefCell::new(None),
            on_close: RefCell::new(None),
            on_appearance_changed: RefCell::new(None),
            on_button_layout_changed: RefCell::new(None),
            on_insets_changed: RefCell::new(None),
            on_back: RefCell::new(None),
            back_enabled: RefCell::new(false),
            hit_test_window_control: RefCell::new(None),
        })
    }

    /// Called when the surface changed size: rotation, split screen, keyboard inset.
    pub(crate) fn handle_resize(&self, new_size: PhysicalSize<u32>) {
        let scale_factor = self.window.scale_factor() as f32;
        let logical = size(
            px(new_size.width as f32 / scale_factor),
            px(new_size.height as f32 / scale_factor),
        );
        {
            let mut state = self.state.borrow_mut();
            state.content_size = logical;
            state.bounds = Bounds {
                origin: Point::default(),
                size: logical,
            };
            state.scale_factor = scale_factor;
            if let Some(renderer) = state.renderer.as_mut() {
                renderer.update_drawable_size(Size {
                    width: gpui::DevicePixels(new_size.width as i32),
                    height: gpui::DevicePixels(new_size.height as i32),
                });
            }
        }
        super::display::set_surface_metrics(new_size.width, new_size.height, scale_factor);
        self.on_resize
            .borrow_mut()
            .as_mut()
            .map(|callback| callback(logical, scale_factor));
        self.request_frame(RequestFrameOptions::default());
    }

    pub(crate) fn request_frame(&self, options: RequestFrameOptions) {
        if let Some(callback) = self.on_request_frame.borrow_mut().as_mut() {
            callback(options);
        }
        // Android has no redraw-request path that survives backgrounding; the window
        // asks winit directly and the loop delivers `RedrawRequested`.
        self.window.request_redraw();
    }

    pub(crate) fn handle_input(&self, input: PlatformInput) {
        if let Some(callback) = self.on_input.borrow_mut().as_mut() {
            callback(input);
        }
    }

    pub(crate) fn set_active(&self, active: bool) {
        self.state.borrow_mut().active = active;
        self.on_active_status_change
            .borrow_mut()
            .as_mut()
            .map(|callback| callback(active));
    }

    pub(crate) fn set_visibility(&self, visibility: WindowVisibility) {
        let changed = {
            let mut state = self.state.borrow_mut();
            let changed = state.visibility != visibility;
            state.visibility = visibility;
            changed
        };
        if changed {
            self.on_visibility_change
                .borrow_mut()
                .as_mut()
                .map(|callback| callback(visibility));
        }
    }

    pub(crate) fn handle_back(&self) -> bool {
        if !*self.back_enabled.borrow() {
            return false;
        }
        if let Some(callback) = self.on_back.borrow_mut().as_mut() {
            callback();
        }
        true
    }

    pub(crate) fn handle_close(&self) -> bool {
        let should_close = self
            .on_should_close
            .borrow_mut()
            .as_mut()
            .map(|callback| callback())
            .unwrap_or(true);
        if should_close {
            if let Some(callback) = self.on_close.borrow_mut().take() {
                callback();
            }
        }
        should_close
    }
}

fn device_size(window: &Window) -> Size<gpui::DevicePixels> {
    let size = window.inner_size();
    Size {
        width: gpui::DevicePixels(size.width.max(1) as i32),
        height: gpui::DevicePixels(size.height.max(1) as i32),
    }
}

/// A handle to the window. Cheap to clone, so the platform can keep one in its
/// registry and still hand the only `dyn PlatformWindow` to GPUI.
#[derive(Clone)]
pub(crate) struct AndroidWindow(Rc<AndroidWindowInner>);

impl AndroidWindow {
    pub(crate) fn new(
        handle: AnyWindowHandle,
        window: Arc<Window>,
        gpu_context: GpuContext,
        bounds: Bounds<gpui::Pixels>,
        scale_factor: f32,
        appearance: WindowAppearance,
    ) -> anyhow::Result<Self> {
        Ok(Self(Rc::new(AndroidWindowInner::new(
            handle,
            window,
            gpu_context,
            bounds,
            scale_factor,
            appearance,
        )?)))
    }

    #[allow(dead_code)] // used by the input layer to route to GPUI
    pub(crate) fn handle(&self) -> AnyWindowHandle {
        self.0.handle
    }

    pub(crate) fn winit_id(&self) -> winit::window::WindowId {
        self.0.window.id()
    }

    pub(crate) fn winit_window(&self) -> &Arc<Window> {
        &self.0.window
    }

    pub(crate) fn handle_resize(&self, new_size: PhysicalSize<u32>) {
        self.0.handle_resize(new_size)
    }

    pub(crate) fn request_frame(&self, options: RequestFrameOptions) {
        self.0.request_frame(options)
    }

    pub(crate) fn set_active(&self, active: bool) {
        self.0.set_active(active)
    }

    #[allow(dead_code)] // called by the lifecycle glue
    pub(crate) fn set_visibility(&self, visibility: WindowVisibility) {
        self.0.set_visibility(visibility)
    }

    #[allow(dead_code)] // called by the input layer
    pub(crate) fn handle_input(&self, input: PlatformInput) {
        self.0.handle_input(input)
    }

    #[allow(dead_code)] // called by the back-button glue
    pub(crate) fn handle_back(&self) -> bool {
        self.0.handle_back()
    }

    pub(crate) fn handle_close(&self) -> bool {
        self.0.handle_close()
    }

    /// Records the modifier state the next input event carries.
    pub(crate) fn set_modifiers(&self, modifiers: Modifiers) {
        self.0.state.borrow_mut().modifiers = modifiers;
    }

    pub(crate) fn current_modifiers(&self) -> Modifiers {
        self.0.state.borrow().modifiers
    }

    pub(crate) fn current_scale_factor(&self) -> f32 {
        self.0.state.borrow().scale_factor
    }

    pub(crate) fn current_mouse_position(&self) -> Point<gpui::Pixels> {
        self.0.state.borrow().mouse_position
    }

    pub(crate) fn set_mouse_position(&self, position: Point<gpui::Pixels>) {
        self.0.state.borrow_mut().mouse_position = position;
    }

    /// Inserts committed input-method text at the caret.
    pub(crate) fn insert_ime_text(&self, text: &str) {
        let mut state = self.0.state.borrow_mut();
        if let Some(handler) = state.input_handler.as_mut() {
            handler.replace_text_in_range(None, text);
        }
    }

    /// Replaces the composing range with marked text.
    pub(crate) fn mark_ime_text(&self, text: &str) {
        let mut state = self.0.state.borrow_mut();
        if let Some(handler) = state.input_handler.as_mut() {
            handler.replace_and_mark_text_in_range(None, text, None);
        }
    }
}

impl HasWindowHandle for AndroidWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        HasWindowHandle::window_handle(&*self.0.window)
    }
}

impl HasDisplayHandle for AndroidWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        HasDisplayHandle::display_handle(&*self.0.window)
    }
}

impl PlatformWindow for AndroidWindow {
    fn bounds(&self) -> Bounds<gpui::Pixels> {
        self.0.state.borrow().bounds
    }

    fn is_maximized(&self) -> bool {
        // Android has no maximized state: an app is either full screen or split.
        false
    }

    fn window_bounds(&self) -> WindowBounds {
        WindowBounds::Windowed(self.0.state.borrow().bounds)
    }

    fn content_size(&self) -> Size<gpui::Pixels> {
        self.0.state.borrow().content_size
    }

    fn resize(&mut self, new_size: Size<gpui::Pixels>) {
        let scale_factor = self.0.state.borrow().scale_factor;
        let physical = PhysicalSize::new(
            (f32::from(new_size.width) * scale_factor).round() as u32,
            (f32::from(new_size.height) * scale_factor).round() as u32,
        );
        // On Android the Activity decides the surface size; asking for one only
        // updates what GPUI believes until the system agrees.
        let _ = self.0.window.request_inner_size(physical);
        self.0.handle_resize(physical);
    }

    fn scale_factor(&self) -> f32 {
        self.0.state.borrow().scale_factor
    }

    fn appearance(&self) -> WindowAppearance {
        // Android reports the system theme through the Activity's UI mode; until that
        // is bridged, the value the platform was constructed with stands in.
        self.0.state.borrow().appearance
    }

    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(Rc::new(super::AndroidDisplay))
    }

    fn mouse_position(&self) -> Point<gpui::Pixels> {
        self.0.state.borrow().mouse_position
    }

    fn modifiers(&self) -> Modifiers {
        self.0.state.borrow().modifiers
    }

    fn capslock(&self) -> Capslock {
        self.0.state.borrow().capslock
    }

    fn set_input_handler(&mut self, input_handler: PlatformInputHandler) {
        let had_handler = self.0.state.borrow().input_handler.is_some();
        self.0.state.borrow_mut().input_handler = Some(input_handler);
        // A focused text field is what makes the soft keyboard appear, and GPUI only
        // tells the platform when to show it, not that it exists.
        if !had_handler {
            self.0.window.set_ime_allowed(true);
        }
    }

    fn take_input_handler(&mut self) -> Option<PlatformInputHandler> {
        let handler = self.0.state.borrow_mut().input_handler.take();
        if handler.is_some() {
            self.0.window.set_ime_allowed(false);
        }
        handler
    }

    fn prompt(
        &self,
        _level: PromptLevel,
        _msg: &str,
        _detail: Option<&str>,
        _answers: &[PromptButton],
    ) -> Option<oneshot::Receiver<usize>> {
        // Android system dialogs need the Activity bridge; the workbench falls back
        // to its own in-app dialogs when a platform declines to prompt.
        None
    }

    fn activate(&self) {
        let _ = self.0.window.focus_window();
    }

    fn is_active(&self) -> bool {
        self.0.state.borrow().active
    }

    fn visibility(&self) -> WindowVisibility {
        self.0.state.borrow().visibility
    }

    fn is_hovered(&self) -> bool {
        self.0.state.borrow().hovered
    }

    fn background_appearance(&self) -> WindowBackgroundAppearance {
        self.0.state.borrow().background_appearance
    }

    fn set_title(&mut self, _title: &str) {
        // The Activity's label is set by the manifest.
    }

    fn set_background_appearance(&self, appearance: WindowBackgroundAppearance) {
        self.0.state.borrow_mut().background_appearance = appearance;
    }

    fn minimize(&self) {
        // No meaning on Android; the Activity is backgrounded by the OS.
    }

    fn zoom(&self) {
        self.toggle_fullscreen();
    }

    fn toggle_fullscreen(&self) {
        let next = !self.0.state.borrow().fullscreen;
        self.0.state.borrow_mut().fullscreen = next;
        self.0.window.set_fullscreen(next.then_some(winit::window::Fullscreen::Borderless(None)));
    }

    fn is_fullscreen(&self) -> bool {
        self.0.state.borrow().fullscreen
    }

    fn on_request_frame(&self, callback: Box<dyn FnMut(RequestFrameOptions)>) {
        *self.0.on_request_frame.borrow_mut() = Some(callback);
    }

    fn on_input(&self, callback: Box<dyn FnMut(PlatformInput) -> gpui::DispatchEventResult>) {
        *self.0.on_input.borrow_mut() = Some(callback);
    }

    fn on_active_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        *self.0.on_active_status_change.borrow_mut() = Some(callback);
    }

    fn on_visibility_change(&self, callback: Box<dyn FnMut(WindowVisibility)>) {
        *self.0.on_visibility_change.borrow_mut() = Some(callback);
    }

    fn on_hover_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        *self.0.on_hover_status_change.borrow_mut() = Some(callback);
    }

    fn on_resize(&self, callback: Box<dyn FnMut(Size<gpui::Pixels>, f32)>) {
        *self.0.on_resize.borrow_mut() = Some(callback);
    }

    fn on_moved(&self, callback: Box<dyn FnMut()>) {
        *self.0.on_moved.borrow_mut() = Some(callback);
    }

    fn on_display_changed(&self, callback: Box<dyn FnMut()>) {
        *self.0.on_display_changed.borrow_mut() = Some(callback);
    }

    fn on_should_close(&self, callback: Box<dyn FnMut() -> bool>) {
        *self.0.on_should_close.borrow_mut() = Some(callback);
    }

    fn on_hit_test_window_control(&self, callback: Box<dyn FnMut() -> Option<WindowControlArea>>) {
        *self.0.hit_test_window_control.borrow_mut() = Some(callback);
    }

    fn on_close(&self, callback: Box<dyn FnOnce()>) {
        *self.0.on_close.borrow_mut() = Some(callback);
    }

    fn on_appearance_changed(&self, callback: Box<dyn FnMut()>) {
        *self.0.on_appearance_changed.borrow_mut() = Some(callback);
    }

    fn on_button_layout_changed(&self, callback: Box<dyn FnMut()>) {
        *self.0.on_button_layout_changed.borrow_mut() = Some(callback);
    }

    fn draw(&self, scene: &Scene) {
        let mut state = self.0.state.borrow_mut();
        let Some(renderer) = state.renderer.as_mut() else {
            return;
        };
        if renderer.device_lost() {
            let renderer_window = RendererWindow(self.0.window.clone());
            if let Err(error) = renderer.recover(&renderer_window) {
                log::warn!("GPU recovery failed, retrying next frame: {error}");
            }
            self.0.window.request_redraw();
            return;
        }
        // winit delivers the authoritative size with `Resized`; syncing here as well
        // covers the frames that arrive before that event.
        renderer.update_drawable_size(device_size(&self.0.window));
        renderer.draw(scene);
    }

    fn sprite_atlas(&self) -> Arc<dyn gpui::PlatformAtlas> {
        self.0.state
            .borrow()
            .renderer
            .as_ref()
            .expect("the renderer is only taken when the window is dropped")
            .sprite_atlas()
            .clone()
    }

    fn is_subpixel_rendering_supported(&self) -> bool {
        self.0.gpu_context
            .borrow()
            .as_ref()
            .is_some_and(|context| context.supports_dual_source_blending())
    }

    fn gpu_specs(&self) -> Option<GpuSpecs> {
        self.0.state.borrow().renderer.as_ref()?.gpu_specs()
    }

    fn update_ime_position(&self, bounds: Bounds<gpui::Pixels>) {
        // Anchors the candidate window under the caret. winit expresses this in
        // physical pixels relative to the window.
        let scale = self.0.state.borrow().scale_factor;
        let position = PhysicalPosition::new(
            (f32::from(bounds.origin.x) * scale) as f64,
            (f32::from(bounds.origin.y) * scale) as f64,
        );
        let size = winit::dpi::PhysicalSize::new(
            (f32::from(bounds.size.width) * scale) as u32,
            (f32::from(bounds.size.height) * scale) as u32,
        );
        self.0.window
            .set_ime_cursor_area(position, size);
    }

    fn window_decorations(&self) -> Decorations {
        // Android has no window decorations to negotiate.
        Decorations::Server
    }

    fn window_controls(&self) -> WindowControls {
        WindowControls::default()
    }

    // Android-specific hooks. GPUI calls these on mobile only.

    fn insets(&self) -> WindowInsets {
        WindowInsets::default()
    }

    fn on_insets_changed(&self, callback: Box<dyn FnMut(WindowInsets)>) {
        *self.0.on_insets_changed.borrow_mut() = Some(callback);
    }

    fn set_back_handler(&self, callback: Box<dyn FnMut()>) {
        *self.0.on_back.borrow_mut() = Some(callback);
    }

    fn set_back_enabled(&self, enabled: bool) {
        *self.0.back_enabled.borrow_mut() = enabled;
    }

    fn show_soft_keyboard(&self) {
        self.0.window.set_ime_allowed(true);
    }

    fn hide_soft_keyboard(&self) {
        self.0.window.set_ime_allowed(false);
    }
}

impl Drop for AndroidWindowInner {
    fn drop(&mut self) {
        if let Some(renderer) = self.state.borrow_mut().renderer.as_mut() {
            renderer.destroy();
        }
    }
}
