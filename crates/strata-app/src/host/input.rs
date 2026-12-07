use std::{collections::BTreeMap, fmt::Write, time::Duration};

pub use winit::{event::MouseButton, keyboard::KeyCode};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

pub struct DoubleTapDetector {
    window: Duration,
    last: Option<(Direction, Duration)>,
}

impl Default for DoubleTapDetector {
    fn default() -> Self {
        Self::new(Duration::from_millis(260))
    }
}

impl DoubleTapDetector {
    pub fn new(window: Duration) -> Self {
        Self { window, last: None }
    }

    /// Supply monotonic elapsed time and call only for fresh press edges.
    pub fn press(&mut self, direction: Direction, now: Duration) -> bool {
        if self.last.is_some_and(|(previous, at)| {
            previous == direction && now.checked_sub(at).is_some_and(|dt| dt <= self.window)
        }) {
            self.reset();
            true
        } else {
            self.last = Some((direction, now));
            false
        }
    }

    pub fn reset(&mut self) {
        self.last = None;
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum PhysicalBinding {
    Key(KeyCode),
    Mouse(MouseButton),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BindingSlot {
    Primary,
    Secondary,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BindingError {
    UnknownAction,
    ReservedEscape,
    DuplicateBinding,
    InvalidFormat,
}

type Slots = [Option<PhysicalBinding>; 2];

#[derive(Default)]
pub struct InputBindingsManager {
    actions: BTreeMap<String, Slots>,
    capture: Option<(String, BindingSlot)>,
}

impl InputBindingsManager {
    pub fn register(&mut self, action: impl Into<String>) {
        self.actions.entry(action.into()).or_default();
    }

    pub fn bindings(&self, action: &str) -> Option<Slots> {
        self.actions.get(action).copied()
    }

    pub fn action_for(&self, code: PhysicalBinding) -> Option<&str> {
        self.owner(code).map(|(action, _)| action)
    }

    fn owner(&self, code: PhysicalBinding) -> Option<(&str, usize)> {
        self.actions.iter().find_map(|(action, slots)| {
            slots
                .iter()
                .position(|slot| *slot == Some(code))
                .map(|index| (action.as_str(), index))
        })
    }

    pub fn assign(
        &mut self,
        action: &str,
        slot: BindingSlot,
        code: Option<PhysicalBinding>,
    ) -> Result<(), BindingError> {
        if code == Some(PhysicalBinding::Key(KeyCode::Escape)) {
            return Err(BindingError::ReservedEscape);
        }
        let index = slot as usize;
        let old = self.bindings(action).ok_or(BindingError::UnknownAction)?[index];
        if let Some((other, other_slot)) = code.and_then(|code| self.owner(code)) {
            let other = other.to_owned();
            self.actions.get_mut(&other).unwrap()[other_slot] = old;
        }
        self.actions.get_mut(action).unwrap()[index] = code;
        Ok(())
    }

    pub fn begin_capture(&mut self, action: &str, slot: BindingSlot) -> Result<(), BindingError> {
        if !self.actions.contains_key(action) {
            return Err(BindingError::UnknownAction);
        }
        self.capture = Some((action.into(), slot));
        Ok(())
    }

    pub fn cancel_capture(&mut self) -> bool {
        self.capture.take().is_some()
    }

    pub fn capture(&mut self, code: PhysicalBinding) -> Result<bool, BindingError> {
        let Some((action, slot)) = self.capture.take() else {
            return Ok(false);
        };
        if let Err(error) = self.assign(&action, slot, Some(code)) {
            self.capture = Some((action, slot));
            return Err(error);
        }
        Ok(true)
    }

    /// Versioned text with UTF-8 action IDs escaped as hex and named physical codes.
    pub fn to_text(&self) -> String {
        let mut text = String::from("bindings-v1\n");
        for (action, [first, second]) in &self.actions {
            for byte in action.bytes() {
                write!(text, "{byte:02x}").unwrap();
            }
            writeln!(text, "\t{}\t{}", encode(*first), encode(*second)).unwrap();
        }
        text
    }

    pub fn from_text(text: &str) -> Result<Self, BindingError> {
        let mut lines = text.lines();
        if lines.next() != Some("bindings-v1") {
            return Err(BindingError::InvalidFormat);
        }
        let mut bindings = Self::default();
        for line in lines {
            let fields: Vec<_> = line.split('\t').collect();
            let [id, first, second] = fields.as_slice() else {
                return Err(BindingError::InvalidFormat);
            };
            let id = decode_action(id).ok_or(BindingError::InvalidFormat)?;
            if bindings.actions.contains_key(&id) {
                return Err(BindingError::InvalidFormat);
            }
            bindings.register(&id);
            for (slot, field) in [
                (BindingSlot::Primary, first),
                (BindingSlot::Secondary, second),
            ] {
                let code = decode(field).ok_or(BindingError::InvalidFormat)?;
                if code.and_then(|code| bindings.owner(code)).is_some() {
                    return Err(BindingError::DuplicateBinding);
                }
                bindings.assign(&id, slot, code)?;
            }
        }
        Ok(bindings)
    }
}

fn decode_action(encoded: &str) -> Option<String> {
    if encoded.len() % 2 != 0 || !encoded.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let bytes = (0..encoded.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&encoded[index..index + 2], 16).ok())
        .collect::<Option<Vec<_>>>()?;
    String::from_utf8(bytes).ok()
}

fn encode(binding: Option<PhysicalBinding>) -> String {
    match binding {
        None => "-".into(),
        Some(PhysicalBinding::Key(key)) => format!("key:{key:?}"),
        Some(PhysicalBinding::Mouse(button)) => {
            let number = match button {
                MouseButton::Left => "left".into(),
                MouseButton::Right => "right".into(),
                MouseButton::Middle => "middle".into(),
                MouseButton::Back => "back".into(),
                MouseButton::Forward => "forward".into(),
                MouseButton::Other(index) => index.to_string(),
            };
            format!("mouse:{number}")
        }
    }
}

fn decode(binding: &str) -> Option<Option<PhysicalBinding>> {
    if binding == "-" {
        return Some(None);
    }
    let (kind, code) = binding.split_once(':')?;
    let parsed = match kind {
        "key" => PhysicalBinding::Key(decode_key(code)?),
        "mouse" => PhysicalBinding::Mouse(match code {
            "left" => MouseButton::Left,
            "right" => MouseButton::Right,
            "middle" => MouseButton::Middle,
            "back" => MouseButton::Back,
            "forward" => MouseButton::Forward,
            _ => MouseButton::Other(code.parse().ok()?),
        }),
        _ => return None,
    };
    Some(Some(parsed))
}

macro_rules! persisted_keys {
    ($($key:ident),+ $(,)?) => {
        fn decode_key(name: &str) -> Option<KeyCode> {
            match name {
                $(stringify!($key) => Some(KeyCode::$key),)+
                _ => None,
            }
        }
    };
}

// Persist names from the pinned keyboard API, independent of enum discriminants.
persisted_keys!(
    Backquote,
    Backslash,
    BracketLeft,
    BracketRight,
    Comma,
    Digit0,
    Digit1,
    Digit2,
    Digit3,
    Digit4,
    Digit5,
    Digit6,
    Digit7,
    Digit8,
    Digit9,
    Equal,
    IntlBackslash,
    IntlRo,
    IntlYen,
    KeyA,
    KeyB,
    KeyC,
    KeyD,
    KeyE,
    KeyF,
    KeyG,
    KeyH,
    KeyI,
    KeyJ,
    KeyK,
    KeyL,
    KeyM,
    KeyN,
    KeyO,
    KeyP,
    KeyQ,
    KeyR,
    KeyS,
    KeyT,
    KeyU,
    KeyV,
    KeyW,
    KeyX,
    KeyY,
    KeyZ,
    Minus,
    Period,
    Quote,
    Semicolon,
    Slash,
    AltLeft,
    AltRight,
    Backspace,
    CapsLock,
    ContextMenu,
    ControlLeft,
    ControlRight,
    Enter,
    SuperLeft,
    SuperRight,
    ShiftLeft,
    ShiftRight,
    Space,
    Tab,
    Convert,
    KanaMode,
    Lang1,
    Lang2,
    Lang3,
    Lang4,
    Lang5,
    NonConvert,
    Delete,
    End,
    Help,
    Home,
    Insert,
    PageDown,
    PageUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    ArrowUp,
    NumLock,
    Numpad0,
    Numpad1,
    Numpad2,
    Numpad3,
    Numpad4,
    Numpad5,
    Numpad6,
    Numpad7,
    Numpad8,
    Numpad9,
    NumpadAdd,
    NumpadBackspace,
    NumpadClear,
    NumpadClearEntry,
    NumpadComma,
    NumpadDecimal,
    NumpadDivide,
    NumpadEnter,
    NumpadEqual,
    NumpadHash,
    NumpadMemoryAdd,
    NumpadMemoryClear,
    NumpadMemoryRecall,
    NumpadMemoryStore,
    NumpadMemorySubtract,
    NumpadMultiply,
    NumpadParenLeft,
    NumpadParenRight,
    NumpadStar,
    NumpadSubtract,
    Escape,
    Fn,
    FnLock,
    PrintScreen,
    ScrollLock,
    Pause,
    BrowserBack,
    BrowserFavorites,
    BrowserForward,
    BrowserHome,
    BrowserRefresh,
    BrowserSearch,
    BrowserStop,
    Eject,
    LaunchApp1,
    LaunchApp2,
    LaunchMail,
    MediaPlayPause,
    MediaSelect,
    MediaStop,
    MediaTrackNext,
    MediaTrackPrevious,
    Power,
    Sleep,
    AudioVolumeDown,
    AudioVolumeMute,
    AudioVolumeUp,
    WakeUp,
    Meta,
    Hyper,
    Turbo,
    Abort,
    Resume,
    Suspend,
    Again,
    Copy,
    Cut,
    Find,
    Open,
    Paste,
    Props,
    Select,
    Undo,
    Hiragana,
    Katakana,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    F13,
    F14,
    F15,
    F16,
    F17,
    F18,
    F19,
    F20,
    F21,
    F22,
    F23,
    F24,
    F25,
    F26,
    F27,
    F28,
    F29,
    F30,
    F31,
    F32,
    F33,
    F34,
    F35,
);
