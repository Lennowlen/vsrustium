//! `impl Platform` for Android.
//!
//! The renderer, text shaping and the executor machinery are shared with the other
//! backends. What this file owns is the Android answer to each question GPUI asks:
//! how to wake the UI thread, what a display is, where fonts come from, and which
//! desktop-only services have no Android equivalent yet.

use super::{
    AndroidDispatcher, AndroidDisplay, AndroidWindow, CallbackSlot, UserEvent, events,
    application::{build_event_loop, create_window, install_event_loop, take_android_app},
    display::set_surface_metrics,
};
use anyhow::{Result, anyhow};
use futures::channel::oneshot;
use gpui::{
    Action, AnyWindowHandle, AppLifecyclePhase, BackgroundExecutor, ClipboardItem,
    CursorStyle, DummyKeyboardMapper, ForegroundExecutor, Keymap, Menu, MenuItem,
    PathPromptOptions, Platform, PlatformDisplay, PlatformInfo, PlatformKeyboardLayout,
    PlatformKeyboardMapper, PlatformTextSystem, PowerMode, ThermalState, WindowAppearance,
    WindowButtonLayout, WindowParams, OperatingSystem, PlatformTarget,
    ActivityGuard, Task,
};
use gpui_wgpu::{CosmicTextSystem, GpuContext};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};
use winit::{
    event::{ElementState, WindowEvent},
    platform::android::EventLoopBuilderExtAndroid,
    event_loop::EventLoopProxy,
    window::WindowId,
};

/// The system font family Android always ships, used as GPUI's fallback.
const ANDROID_FALLBACK_FAMILY: &str = "Roboto";

pub struct AndroidPlatform {
    dispatcher: Arc<AndroidDispatcher>,
    proxy: EventLoopProxy<UserEvent>,
    background_executor: BackgroundExecutor,
    foreground_executor: ForegroundExecutor,
    text_system: Arc<dyn PlatformTextSystem>,
    displays: Vec<Rc<dyn PlatformDisplay>>,
    active_window: RefCell<Option<AnyWindowHandle>>,
    // Windows GPUI owns, in creation order. Kept so events winit delivers can be
    // routed back to the window that registered for them.
    windows: RefCell<Vec<AndroidWindow>>,
    // One GPU context shared by every window, as the Linux backend does.
    gpu_context: GpuContext,
    clipboard: RefCell<Option<String>>,
    quit: CallbackSlot<Box<dyn FnMut() -> bool>>,
    reopen: CallbackSlot<Box<dyn FnMut()>>,
    open_urls: CallbackSlot<Box<dyn FnMut(Vec<String>)>>,
    app_lifecycle: CallbackSlot<Box<dyn FnMut(AppLifecyclePhase)>>,
    memory_warning: CallbackSlot<Box<dyn FnMut()>>,
    displays_changed: CallbackSlot<Box<dyn FnMut()>>,
    system_sleep: CallbackSlot<Box<dyn FnMut()>>,
    system_wake: CallbackSlot<Box<dyn FnMut()>>,
    thermal_change: CallbackSlot<Box<dyn FnMut()>>,
    keyboard_layout_change: CallbackSlot<Box<dyn FnMut()>>,
    window_appearance: RefCell<WindowAppearance>,
}

impl AndroidPlatform {
    pub(crate) fn new() -> Self {
        let android_app = take_android_app()
            .expect("android_main must register the AndroidApp before starting GPUI");
        // The Activity knows its window size before any surface exists, which is
        // enough for the first layout pass. The window republishes it on resume.
        let rect = android_app.content_rect();
        let width = (rect.right - rect.left).max(0) as u32;
        let height = (rect.bottom - rect.top).max(0) as u32;
        set_surface_metrics(width, height, 1.0);

        let mut builder = build_event_loop();
        builder.with_android_app(android_app);
        let event_loop = builder.build();
        let event_loop = event_loop.expect("failed to build the Android event loop");
        let proxy = event_loop.create_proxy();
        install_event_loop(event_loop);

        let dispatcher = Arc::new(AndroidDispatcher::new(proxy.clone()));
        let background_executor = BackgroundExecutor::new(dispatcher.clone());
        let foreground_executor = ForegroundExecutor::new(dispatcher.clone());

        Self {
            dispatcher,
            proxy,
            background_executor,
            foreground_executor,
            text_system: Arc::new(load_android_text_system()),
            displays: vec![Rc::new(AndroidDisplay)],
            active_window: RefCell::new(None),
            windows: RefCell::new(Vec::new()),
            gpu_context: std::rc::Rc::new(std::cell::RefCell::new(None)),
            clipboard: RefCell::new(None),
            quit: CallbackSlot::default(),
            reopen: CallbackSlot::default(),
            open_urls: CallbackSlot::default(),
            app_lifecycle: CallbackSlot::default(),
            memory_warning: CallbackSlot::default(),
            displays_changed: CallbackSlot::default(),
            system_sleep: CallbackSlot::default(),
            system_wake: CallbackSlot::default(),
            thermal_change: CallbackSlot::default(),
            keyboard_layout_change: CallbackSlot::default(),
            window_appearance: RefCell::new(WindowAppearance::Light),
        }
    }

    /// Runs everything the dispatcher queued for the UI thread.
    pub(crate) fn drain_main_queue(&self) {
        self.dispatcher.drain_main_queue();
    }

    /// Forwards a winit window event into the window that registered for it.
    pub(crate) fn dispatch_window_event(&self, window_id: WindowId, event: WindowEvent) {
        let Some(window) = self
            .windows
            .borrow()
            .iter()
            .find(|window| window.winit_id() == window_id)
            .cloned()
        else {
            log::trace!("event for an unknown window {window_id:?}");
            return;
        };
        match event {
            WindowEvent::Resized(size) => window.handle_resize(size),
            WindowEvent::ScaleFactorChanged { .. } => {
                window.handle_resize(window.winit_window().inner_size());
            }
            // GPUI draws when it is asked for a frame, so a redraw request is a frame
            // request rather than a direct draw.
            WindowEvent::RedrawRequested => window.request_frame(Default::default()),
            WindowEvent::Focused(focused) => window.set_active(focused),
            WindowEvent::CloseRequested => {
                if window.handle_close() {
                    self.windows
                        .borrow_mut()
                        .retain(|candidate| candidate.winit_id() != window_id);
                }
            }
            WindowEvent::ModifiersChanged(inner) => {
                let modifiers = events::modifiers(inner.state());
                window.set_modifiers(modifiers);
                window.handle_input(events::modifiers_changed(inner.state()));
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let modifiers = window.current_modifiers();
                if let Some(input) = events::key_input(&event, modifiers) {
                    window.handle_input(input);
                }
            }
            WindowEvent::Touch(touch) => {
                let input = events::touch(&touch, window.current_scale_factor());
                window.handle_input(input);
            }
            WindowEvent::CursorMoved { position, .. } => {
                let scale = window.current_scale_factor();
                let modifiers = window.current_modifiers();
                let point = gpui::Point::new(
                    gpui::px(position.x as f32 / scale),
                    gpui::px(position.y as f32 / scale),
                );
                window.set_mouse_position(point);
                window.handle_input(events::mouse_move(point, modifiers));
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let Some(button) = events::mouse_button(button) else {
                    return;
                };
                let modifiers = window.current_modifiers();
                let position = window.current_mouse_position();
                let input = match state {
                    ElementState::Pressed => events::mouse_down(button, position, modifiers),
                    ElementState::Released => events::mouse_up(button, position, modifiers),
                };
                window.handle_input(input);
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let modifiers = window.current_modifiers();
                let position = window.current_mouse_position();
                window.handle_input(events::scroll(delta, position, modifiers));
            }
            WindowEvent::CursorLeft { .. } => {
                window.handle_input(gpui::PlatformInput::MouseExited(gpui::MouseExitEvent {
                    position: window.current_mouse_position(),
                    pressed_button: None,
                    modifiers: window.current_modifiers(),
                }));
            }
            WindowEvent::Ime(ime) => match events::ime(&ime, window.current_modifiers()) {
                Some(events::ImeAction::Key(keystroke)) => {
                    window.handle_input(gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
                        keystroke,
                        is_held: false,
                        prefer_character_input: true,
                    }));
                }
                Some(events::ImeAction::Insert(text)) => window.insert_ime_text(&text),
                Some(events::ImeAction::Mark(text)) => window.mark_ime_text(&text),
                None => {}
            },
            _ => {}
        }
    }

    /// Tells the application that the OS moved it between lifecycle phases.
    pub(crate) fn notify_lifecycle(&self, phase: AppLifecyclePhase) {
        self.app_lifecycle.with(|callback| callback(phase));
    }

    #[allow(dead_code)] // wired to onTrimMemory by the activity layer
    pub(crate) fn notify_memory_warning(&self) {
        self.memory_warning.with(|callback| callback());
    }

    #[allow(dead_code)] // consumed by the window layer
    pub(crate) fn set_active_window(&self, handle: Option<AnyWindowHandle>) {
        *self.active_window.borrow_mut() = handle;
    }
}

/// Builds the text system from the fonts the device actually ships.
///
/// `FontSystem::new()` discovers fonts through fontconfig, which Android does not
/// have, so an empty database would render every glyph as tofu. Android keeps its
/// fonts as ordinary files under `/system/fonts`, which is a directory we can read.
fn load_android_text_system() -> CosmicTextSystem {
    let text_system = CosmicTextSystem::new_without_system_fonts(ANDROID_FALLBACK_FAMILY);
    let mut fonts = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/system/fonts") {
        for entry in entries.flatten() {
            let path = entry.path();
            let extension = path.extension().and_then(|value| value.to_str());
            if !matches!(extension, Some("ttf" | "otf" | "ttc")) {
                continue;
            }
            match std::fs::read(&path) {
                Ok(bytes) => fonts.push(std::borrow::Cow::Owned(bytes)),
                Err(error) => log::warn!("could not read {}: {error}", path.display()),
            }
        }
    }
    if fonts.is_empty() {
        log::error!("no fonts were found in /system/fonts; text will not render");
    } else {
        use gpui::PlatformTextSystem as _;
        if let Err(error) = text_system.add_fonts(fonts) {
            log::error!("failed to register the device fonts: {error}");
        }
    }
    text_system
}

impl Platform for AndroidPlatform {
    fn platform_info(&self) -> PlatformInfo {
        PlatformInfo {
            os: OperatingSystem::Android,
            target: PlatformTarget::Native,
        }
    }

    fn background_executor(&self) -> BackgroundExecutor {
        self.background_executor.clone()
    }

    fn foreground_executor(&self) -> ForegroundExecutor {
        self.foreground_executor.clone()
    }

    fn text_system(&self) -> Arc<dyn PlatformTextSystem> {
        self.text_system.clone()
    }

    fn run(&self, on_finish_launching: Box<dyn 'static + FnOnce()>) {
        // `run` takes the loop out of the thread-local, so it can only be called once.
        let Some(platform) = super::current_platform_weak() else {
            log::error!("run() called without a live Android platform");
            return;
        };
        super::application::run(platform, on_finish_launching);
    }

    fn quit(&self) {
        let _ = self.proxy.send_event(UserEvent::Exit);
    }

    fn restart(&self, _binary_path: Option<PathBuf>, _arguments: Vec<std::ffi::OsString>) {
        // Android restarts an app by the launcher; there is no re-exec path.
        self.quit();
    }

    fn activate(&self, _ignoring_other_apps: bool) {}

    fn hide(&self) {}

    fn hide_other_apps(&self) {}

    fn unhide_other_apps(&self) {}

    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        self.displays.clone()
    }

    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        self.displays.first().cloned()
    }

    fn on_displays_changed(&self, callback: Box<dyn FnMut()>) {
        self.displays_changed.set(callback);
    }

    fn active_window(&self) -> Option<AnyWindowHandle> {
        *self.active_window.borrow()
    }

    fn open_window(
        &self,
        handle: AnyWindowHandle,
        options: WindowParams,
    ) -> Result<Box<dyn gpui::PlatformWindow>> {
        let scale_factor = AndroidDisplay.scale_factor();
        let physical = winit::dpi::PhysicalSize::new(
            (f32::from(options.bounds.size.width) * scale_factor).round().max(1.0) as u32,
            (f32::from(options.bounds.size.height) * scale_factor).round().max(1.0) as u32,
        );
        let title = options
            .titlebar
            .as_ref()
            .and_then(|titlebar| titlebar.title.clone())
            .map(|title| title.to_string())
            .unwrap_or_default();
        let attributes = winit::window::Window::default_attributes()
            .with_title(title)
            .with_inner_size(physical)
            .with_visible(options.show)
            .with_resizable(options.is_resizable);

        let window = create_window(attributes)
            .ok_or_else(|| anyhow!("Android could not create a window outside an event-loop callback"))?;
        let window = AndroidWindow::new(
            handle,
            window,
            self.gpu_context.clone(),
            options.bounds,
            scale_factor,
            *self.window_appearance.borrow(),
        )?;

        self.windows.borrow_mut().push(window.clone());
        *self.active_window.borrow_mut() = Some(handle);
        // The first frame arrives through the same path as every later one.
        window.request_frame(Default::default());
        Ok(Box::new(window))
    }

    fn window_appearance(&self) -> WindowAppearance {
        *self.window_appearance.borrow()
    }

    fn button_layout(&self) -> Option<WindowButtonLayout> {
        None
    }

    fn open_url(&self, _url: &str) {
        // Intent dispatch lands with the window layer, once there is an Activity
        // context to start the intent from.
    }

    fn on_open_urls(&self, callback: Box<dyn FnMut(Vec<String>)>) {
        self.open_urls.set(callback);
    }

    fn register_url_scheme(&self, _url: &str) -> Task<Result<()>> {
        Task::ready(Err(anyhow!(
            "Android declares intent filters in the manifest, not at runtime"
        )))
    }

    fn prompt_for_paths(
        &self,
        _options: PathPromptOptions,
    ) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
        unsupported_path_prompt()
    }

    fn prompt_for_new_path(
        &self,
        _directory: &Path,
        _suggested_name: Option<&str>,
    ) -> oneshot::Receiver<Result<Option<PathBuf>>> {
        let (sender, receiver) = oneshot::channel();
        drop(sender.send(Err(anyhow!(
            "file pickers need the Storage Access Framework bridge, which the window layer adds"
        ))));
        receiver
    }

    fn can_select_mixed_files_and_dirs(&self) -> bool {
        false
    }

    fn reveal_path(&self, _path: &Path) {}

    fn open_with_system(&self, _path: &Path) {}

    fn on_quit(&self, callback: Box<dyn FnMut() -> bool>) {
        self.quit.set(callback);
    }

    fn on_reopen(&self, callback: Box<dyn FnMut()>) {
        self.reopen.set(callback);
    }

    fn on_system_sleep(&self, callback: Box<dyn FnMut()>) {
        self.system_sleep.set(callback);
    }

    fn on_system_wake(&self, callback: Box<dyn FnMut()>) {
        self.system_wake.set(callback);
    }

    fn on_app_lifecycle(&self, callback: Box<dyn FnMut(AppLifecyclePhase)>) {
        self.app_lifecycle.set(callback);
    }

    fn on_memory_warning(&self, callback: Box<dyn FnMut()>) {
        self.memory_warning.set(callback);
    }

    fn set_menus(&self, _menus: Vec<Menu>, _keymap: &Keymap) {}

    fn set_dock_menu(&self, _menu: Vec<MenuItem>, _keymap: &Keymap) {}

    fn on_app_menu_action(&self, _callback: Box<dyn FnMut(&dyn Action)>) {}

    fn on_will_open_app_menu(&self, _callback: Box<dyn FnMut()>) {}

    fn on_validate_app_menu_command(&self, _callback: Box<dyn FnMut(&dyn Action) -> bool>) {}

    fn thermal_state(&self) -> ThermalState {
        // Android exposes thermal status through `PowerManager`; wiring it needs the
        // JNI bridge that arrives with the window layer.
        ThermalState::Nominal
    }

    fn on_thermal_state_change(&self, callback: Box<dyn FnMut()>) {
        self.thermal_change.set(callback);
    }

    fn power_mode(&self) -> PowerMode {
        PowerMode::Unknown
    }

    fn prevent_idle_sleep(&self, _reason: &str) -> Task<Result<ActivityGuard>> {
        Task::ready(Ok(ActivityGuard::noop()))
    }

    fn app_path(&self) -> Result<PathBuf> {
        std::env::current_exe().map_err(|error| anyhow!("could not resolve the app path: {error}"))
    }

    fn path_for_auxiliary_executable(&self, name: &str) -> Result<PathBuf> {
        Err(anyhow!(
            "Android has no auxiliary executables: {name} must be bundled as a library or asset"
        ))
    }

    fn set_cursor_style(&self, _style: CursorStyle) {}

    fn hide_cursor_until_mouse_moves(&self) {}

    fn is_cursor_visible(&self) -> bool {
        true
    }

    fn should_auto_hide_scrollbars(&self) -> bool {
        // Touch has no hover, so scrollbars behave like the mobile platforms.
        true
    }

    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        self.clipboard
            .borrow()
            .clone()
            .map(|text| ClipboardItem::new_string(text))
    }

    fn write_to_clipboard(&self, item: ClipboardItem) {
        if let Some(text) = item.text() {
            *self.clipboard.borrow_mut() = Some(text.to_string());
        }
    }

    fn write_credentials(&self, _url: &str, _username: &str, _password: &[u8]) -> Task<Result<()>> {
        Task::ready(Err(anyhow!("credential storage is not wired on Android yet")))
    }

    fn read_credentials(&self, _url: &str) -> Task<Result<Option<(String, Vec<u8>)>>> {
        Task::ready(Err(anyhow!("credential storage is not wired on Android yet")))
    }

    fn delete_credentials(&self, _url: &str) -> Task<Result<()>> {
        Task::ready(Err(anyhow!("credential storage is not wired on Android yet")))
    }

    fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        Box::new(AndroidKeyboardLayout)
    }

    fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper> {
        Rc::new(DummyKeyboardMapper)
    }

    fn on_keyboard_layout_change(&self, callback: Box<dyn FnMut()>) {
        self.keyboard_layout_change.set(callback);
    }
}

struct AndroidKeyboardLayout;

impl PlatformKeyboardLayout for AndroidKeyboardLayout {
    fn id(&self) -> &str {
        // The soft keyboard's layout is chosen by the input method, and the hardware
        // keyboard reports its own key codes; there is no named layout to expose.
        "android"
    }

    fn name(&self) -> &str {
        "Android"
    }
}

fn unsupported_path_prompt() -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
    let (sender, receiver) = oneshot::channel();
    drop(sender.send(Err(anyhow!(
        "the Storage Access Framework picker is not implemented yet"
    ))));
    receiver
}
