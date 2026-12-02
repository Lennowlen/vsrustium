# Android port

Status of the port of VSRustium to Android, and the reasoning behind its shape.

## The decision that makes this feasible

VSRustium draws with GPUI from `longbridge/gpui-fast`. That fork already splits its
backends into separate crates — `gpui_ios`, `gpui_linux`, `gpui_macos`, `gpui_windows`,
`gpui_web` — and keeps the renderer in `gpui_wgpu`, which is backend-agnostic. Text
shaping is `cosmic-text`, not a platform API.

So the port does **not** reimplement a renderer, a layout engine or a text stack. It adds
one crate, `native/crates/gpui_android`, that answers the platform questions GPUI asks.

Two choices define it:

1. **wgpu, not a new renderer.** `WgpuRenderer::new` takes anything implementing
   `HasWindowHandle`, and wgpu speaks Vulkan and GLES on Android. `gpui_wgpu` is reused
   as-is.
2. **winit, not hand-written JNI.** winit's `android-native-activity` backend owns the
   Activity glue, the surface-destroy/recreate dance, touch and keyboard events, and the
   input-method connection. Writing that by hand is the single largest piece of the iOS
   backend (`ios/text_input.rs` alone is 50 KB) and winit already has it.

## What exists today

| Piece | State |
|---|---|
| `gpui_android` crate skeleton | done |
| Main-thread dispatcher (`dispatcher.rs`) | done — priority queue + worker threads + timer thread, woken by `EventLoopProxy` |
| Display (`display.rs`) | done — single Activity display, metrics published by the window |
| Text system | done — `cosmic-text` seeded from `/system/fonts`, since Android has no fontconfig |
| Event loop / lifecycle (`application.rs`) | done — winit `ApplicationHandler`, `resumed`/`suspended` → `AppLifecyclePhase` |
| `impl Platform` (`platform.rs`) | done, with desktop-only services stubbed and marked |
| `impl PlatformWindow` (`window.rs`) | **not written** — `open_window` returns an error saying so |
| Input and IME wiring | not written (depends on `window.rs`) |
| Gradle project | shell in `android/` |
| APK | **built** � `id.rann.vsrustium`, arm64-v8a, minSdk 26, 15.3 MB |

`open_window` is the honest boundary: everything above compiles and runs, and the first
window is the next piece of work.

## Order of work

1. `window.rs`: `impl PlatformWindow` over a winit `Window`, with `WgpuRenderer` drawing
   into it. This is the point where something appears on screen.
2. Input: winit `WindowEvent` → GPUI `PlatformInput`, including touch scrolling and the
   soft keyboard (`Ime` events plus `set_ime_cursor_area`).
3. Extension host: Bun has no Android build. The realistic replacement is
   `nodejs-mobile`, which is Node.js built to be embedded through JNI. Decide this
   before spending time on the workbench layer — it can invalidate the port.
4. Workbench adaptation: menus and dialogs are native on desktop and do not exist here;
   file access goes through the Storage Access Framework.

## Why the Linux binary cannot simply be shipped

The Linux release targets glibc 2.39; Android uses bionic. Running it under Termux and a
proot root filesystem satisfies glibc but leaves no Vulkan driver: Kirin's Maleoon GPU
has no Mesa support in a Linux userspace. The renderer would have nothing to draw on.

## Building

```sh
# Rust half (cdylib, Android loads it through JNI)
cd native
cargo ndk -t arm64-v8a -o ../android/app/src/main/jniLibs build --release -p android_probe

# APK
cd ../android
./gradlew assembleDebug        # runs the cargo step first
./gradlew assembleDebug -PskipRust   # repackage an existing .so
```

Toolchain notes that cost time the first round:

- The workspace pins Rust 1.100.0 in `native/rust-toolchain.toml`. On a machine without
  the MSVC linker, install `1.100.0-x86_64-pc-windows-gnu` and set `RUSTUP_TOOLCHAIN`.
  (`link.exe` from Git's usr/bin shadows MSVC's and breaks any MSVC host build.)
- Gradle does not inherit the shell PATH, and Windows resolves the program through the
  *parent* process PATH, so the task names `cargo.exe` by absolute path.
- A release build of the whole stack takes ~10 minutes and about 15 GB of `target/`.
  Strip `libandroid_probe.so` with the NDK's `llvm-strip` before packaging: 221 MB
  becomes 15.3 MB. AGP caches the merged native libs, so clear
  `app/build/intermediates/merged_native_libs` to repackage a stripped library.
- The hardware keyboard and mouse attach over Bluetooth/USB and arrive as ordinary
  winit key and pointer events; nothing Android-specific is needed for them.
