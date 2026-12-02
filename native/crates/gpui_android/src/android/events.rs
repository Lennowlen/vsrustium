//! Conversion from winit input events to GPUI input events.
//!
//! The vocabulary is GPUI's, not Android's: touch arrives as
//! [`PlatformInput::Touch`] and GPUI's own recognizers turn pans into scrolls and
//! taps into clicks, which is what the iOS backend relies on too. Keyboard and
//! pointer events map one-to-one, and IME follows the same shape the Linux backend
//! uses so the editor sees identical text input.

use gpui::{
    Capslock, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, ModifiersChangedEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point, ScrollDelta,
    ScrollEvent, ScrollSource, TouchEvent, TouchId, TouchPhase, px,
};
use winit::{
    event::{
        ElementState, Ime, KeyEvent, MouseButton as WinitMouseButton, MouseScrollDelta, Touch,
        TouchPhase as WinitTouchPhase,
    },
    keyboard::{Key, ModifiersState, NamedKey},
};

pub(crate) fn modifiers(state: ModifiersState) -> Modifiers {
    Modifiers {
        control: state.control_key(),
        alt: state.alt_key(),
        shift: state.shift_key(),
        // No Command key on Android; the Windows/Super key maps to `platform`,
        // which is what external keyboards send.
        platform: state.super_key(),
        function: false,
    }
}

pub(crate) fn modifiers_changed(state: ModifiersState) -> PlatformInput {
    PlatformInput::ModifiersChanged(ModifiersChangedEvent {
        modifiers: modifiers(state),
        capslock: Capslock::default(),
    })
}

fn touch_phase(phase: WinitTouchPhase) -> TouchPhase {
    match phase {
        WinitTouchPhase::Started => TouchPhase::Started,
        WinitTouchPhase::Moved => TouchPhase::Moved,
        WinitTouchPhase::Ended => TouchPhase::Ended,
        WinitTouchPhase::Cancelled => TouchPhase::Cancelled,
    }
}

/// Converts a touch into window coordinates, which on Android are physical pixels
/// scaled by the display density.
pub(crate) fn touch(touch: &Touch, scale_factor: f32) -> PlatformInput {
    PlatformInput::Touch(TouchEvent {
        id: TouchId(touch.id),
        phase: touch_phase(touch.phase),
        position: Point::new(
            px(touch.location.x as f32 / scale_factor),
            px(touch.location.y as f32 / scale_factor),
        ),
        // Android exposes velocity through the MotionEvent, but winit does not
        // forward a predicted position, and a wrong prediction is worse than none.
        predicted_position: None,
        force: touch.force.map(normalized_force),
    })
}

fn normalized_force(force: winit::event::Force) -> f32 {
    match force {
        winit::event::Force::Calibrated {
            force,
            max_possible_force,
            ..
        } => {
            if max_possible_force > 0.0 {
                (force / max_possible_force).clamp(0.0, 1.0) as f32
            } else {
                1.0
            }
        }
        winit::event::Force::Normalized(value) => value.clamp(0.0, 1.0) as f32,
    }
}

pub(crate) fn mouse_button(button: WinitMouseButton) -> Option<MouseButton> {
    match button {
        WinitMouseButton::Left => Some(MouseButton::Left),
        WinitMouseButton::Right => Some(MouseButton::Right),
        WinitMouseButton::Middle => Some(MouseButton::Middle),
        WinitMouseButton::Back => Some(MouseButton::Navigate(
            gpui::NavigationDirection::Back,
        )),
        WinitMouseButton::Forward => Some(MouseButton::Navigate(
            gpui::NavigationDirection::Forward,
        )),
        WinitMouseButton::Other(_) => None,
    }
}

pub(crate) fn mouse_move(position: Point<Pixels>, modifiers: Modifiers) -> PlatformInput {
    PlatformInput::MouseMove(MouseMoveEvent {
        position,
        pressed_button: None,
        modifiers,
    })
}

pub(crate) fn mouse_down(
    button: MouseButton,
    position: Point<Pixels>,
    modifiers: Modifiers,
) -> PlatformInput {
    PlatformInput::MouseDown(MouseDownEvent {
        button,
        position,
        modifiers,
        click_count: 1,
        first_mouse: false,
    })
}

pub(crate) fn mouse_up(
    button: MouseButton,
    position: Point<Pixels>,
    modifiers: Modifiers,
) -> PlatformInput {
    PlatformInput::MouseUp(MouseUpEvent {
        button,
        position,
        modifiers,
        click_count: 1,
    })
}

pub(crate) fn scroll(
    delta: MouseScrollDelta,
    position: Point<Pixels>,
    modifiers: Modifiers,
) -> PlatformInput {
    let delta = match delta {
        MouseScrollDelta::LineDelta(x, y) => {
            ScrollDelta::Lines(Point::new(x, y))
        }
        MouseScrollDelta::PixelDelta(delta) => ScrollDelta::Pixels(Point::new(
            px(delta.x as f32),
            px(delta.y as f32),
        )),
    };
    PlatformInput::Scroll(ScrollEvent {
        position,
        delta,
        modifiers,
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    })
}

/// The key name GPUI's keybindings use: the unshifted printed character, or a
/// named key such as `enter`, `left`, `f1`.
fn key_name(key: &Key) -> Option<String> {
    match key {
        Key::Character(characters) => Some(characters.to_lowercase()),
        Key::Named(named) => named_key_name(*named).map(str::to_owned),
        Key::Dead(_) | Key::Unidentified(_) => None,
    }
}

fn named_key_name(named: NamedKey) -> Option<&'static str> {
    let name = match named {
        NamedKey::Alt => "alt",
        NamedKey::AltGraph => "altgraph",
        NamedKey::Backspace => "backspace",
        NamedKey::CapsLock => "capslock",
        NamedKey::Control => "control",
        NamedKey::Delete => "delete",
        NamedKey::ArrowDown => "down",
        NamedKey::End => "end",
        NamedKey::Enter => "enter",
        NamedKey::Escape => "escape",
        NamedKey::F1 => "f1",
        NamedKey::F2 => "f2",
        NamedKey::F3 => "f3",
        NamedKey::F4 => "f4",
        NamedKey::F5 => "f5",
        NamedKey::F6 => "f6",
        NamedKey::F7 => "f7",
        NamedKey::F8 => "f8",
        NamedKey::F9 => "f9",
        NamedKey::F10 => "f10",
        NamedKey::F11 => "f11",
        NamedKey::F12 => "f12",
        NamedKey::Home => "home",
        NamedKey::Insert => "insert",
        NamedKey::ArrowLeft => "left",
        NamedKey::ArrowRight => "right",
        NamedKey::Shift => "shift",
        NamedKey::Space => "space",
        NamedKey::Tab => "tab",
        NamedKey::ArrowUp => "up",
        NamedKey::PageDown => "pagedown",
        NamedKey::PageUp => "pageup",
        NamedKey::ContextMenu => "menu",
        NamedKey::PrintScreen => "printscreen",
        NamedKey::ScrollLock => "scrolllock",
        NamedKey::Pause => "pause",
        NamedKey::NumLock => "numlock",
        _ => return None,
    };
    Some(name)
}

fn keystroke(key: &Key, text: Option<&str>, modifiers: Modifiers) -> Option<Keystroke> {
    let key = key_name(key)?;
    // Only printable text becomes `key_char`; function keys and modifiers carry none.
    let key_char = text.filter(|text| !text.is_empty() && !text.chars().any(char::is_control));
    Some(Keystroke {
        modifiers,
        key,
        key_char: key_char.map(str::to_owned),
    })
}

pub(crate) fn key_input(
    event: &KeyEvent,
    modifiers: Modifiers,
) -> Option<PlatformInput> {
    // winit reports text per event; a repeat is the OS autorepeating, not a new press.
    let keystroke = keystroke(&event.logical_key, event.text.as_deref(), modifiers)?;
    match event.state {
        ElementState::Pressed => Some(PlatformInput::KeyDown(KeyDownEvent {
            keystroke,
            is_held: event.repeat,
            prefer_character_input: false,
        })),
        ElementState::Released => Some(PlatformInput::KeyUp(KeyUpEvent { keystroke })),
    }
}

/// What the input method wants done with committed or composed text.
pub(crate) enum ImeAction {
    /// A single character: GPUI treats it as a keystroke, as on Linux, so vim-style
    /// bindings still see the key rather than a raw text insertion.
    Key(Keystroke),
    /// A run of text to insert at the caret.
    Insert(String),
    /// Replaces the composing range with marked text.
    Mark(String),
}

pub(crate) fn ime(event: &Ime, modifiers: Modifiers) -> Option<ImeAction> {
    match event {
        Ime::Commit(text) if text.is_empty() => None,
        Ime::Commit(text) => {
            let mut characters = text.chars();
            match (characters.next(), characters.next()) {
                (Some(single), None) => Some(ImeAction::Key(Keystroke {
                    modifiers,
                    key: single.to_string(),
                    key_char: Some(single.to_string()),
                })),
                _ => Some(ImeAction::Insert(text.clone())),
            }
        }
        Ime::Preedit(text, _range) if text.is_empty() => None,
        Ime::Preedit(text, _range) => Some(ImeAction::Mark(text.clone())),
        Ime::Enabled | Ime::Disabled => None,
    }
}
