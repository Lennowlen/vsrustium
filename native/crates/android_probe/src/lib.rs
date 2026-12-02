//! Android smoke application for the GPUI Android backend.
//!
//! This is the port's kill gate: if this draws and reacts to touch on the device,
//! the backend works and the remaining work is the application layer. It is
//! deliberately not the editor.

#[cfg(target_os = "android")]
mod probe {
    use gpui::{
        App, Context, Render, Window, WindowOptions, div, prelude::*, px, rgb, size,
    };
    use gpui_android::{AndroidApp, register_android_app};

    struct Probe {
        taps: usize,
    }

    impl Render for Probe {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_6()
                .bg(rgb(0x101622))
                .text_color(rgb(0xf5f7ff))
                .child(div().text_3xl().child("VSRustium on Android"))
                .child(div().text_sm().child("GPUI + wgpu, native surface"))
                .child(
                    div()
                        .id("tap-counter")
                        .px_6()
                        .py_3()
                        .rounded_lg()
                        .bg(rgb(0x246bfd))
                        .text_xl()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.taps += 1;
                            cx.notify();
                        }))
                        .child(format!("Taps: {}", self.taps)),
                )
                .child(
                    div()
                        .max_w(px(340.))
                        .text_center()
                        .child("If you can read this and the counter moves, the platform backend works."),
                )
        }
    }

    /// The symbol Android calls instead of `main`.
    /// AndroidApp is winit's handle to the Activity; it crosses the JNI boundary
    /// in winit's own generated glue, which is why the layout is unspecified here.
    #[allow(improper_ctypes_definitions)]
    #[unsafe(no_mangle)]
    pub extern "C" fn android_main(app: AndroidApp) {
        register_android_app(app);
        let platform = gpui_android::current_platform(false);
        let application = gpui::Application::with_platform(platform);
        application.run(|cx: &mut App| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                        origin: gpui::point(gpui::px(0.), gpui::px(0.)),
                        size: size(gpui::px(1280.), gpui::px(800.)),
                    })),
                    ..Default::default()
                },
                |_, cx| cx.new(|_| Probe { taps: 0 }),
            )
            .expect("failed to open the probe window");
            cx.activate(true);
        });
    }
}