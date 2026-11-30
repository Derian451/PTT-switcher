use std::{
    cell::RefCell,
    io,
    mem::size_of,
    ptr::null_mut,
    time::{Duration, Instant},
};

use enigo::{Button, Direction, Enigo, Key, Keyboard, Mouse, Settings};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Input::{
            GetRawInputData, KeyboardAndMouse::*, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
            RAWKEYBOARD, RID_INPUT, RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEKEYBOARD,
            RegisterRawInputDevices,
        },
        WindowsAndMessaging::*,
    },
};

pub struct Event {
    pub key: u16,
    pub down: bool,
    pub at: Instant,
    pub from_ptt: bool,
}

const PTT_INPUT_TAG: usize = 0x5054_5453;

thread_local! {
    static EVENTS: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
}

pub struct RawKeyboard(HWND);

impl RawKeyboard {
    pub fn register() -> io::Result<Self> {
        let window = unsafe {
            CreateWindowExW(
                0,
                windows_sys::core::w!("STATIC"),
                std::ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                null_mut(),
                std::ptr::null(),
            )
        };
        if window.is_null() {
            return Err(io::Error::last_os_error());
        }

        let device = keyboard_registration(window, RIDEV_INPUTSINK);
        if unsafe { RegisterRawInputDevices(&device, 1, size_of::<RAWINPUTDEVICE>() as u32) } == 0 {
            let error = io::Error::last_os_error();
            unsafe { DestroyWindow(window) };
            return Err(error);
        }
        Ok(Self(window))
    }
}

impl Drop for RawKeyboard {
    fn drop(&mut self) {
        let device = keyboard_registration(null_mut(), RIDEV_REMOVE);
        unsafe {
            RegisterRawInputDevices(&device, 1, size_of::<RAWINPUTDEVICE>() as u32);
            DestroyWindow(self.0);
        }
    }
}

fn keyboard_registration(window: HWND, flags: u32) -> RAWINPUTDEVICE {
    RAWINPUTDEVICE {
        usUsagePage: 0x01,
        usUsage: 0x06,
        dwFlags: flags,
        hwndTarget: window,
    }
}

fn raw_key(event: RAWKEYBOARD) -> Option<u16> {
    match event.VKey {
        // Raw Input supplies generic modifiers. Keep the left/right binding distinct.
        VK_SHIFT => {
            let key =
                unsafe { MapVirtualKeyW(u32::from(event.MakeCode), MAPVK_VSC_TO_VK_EX) } as u16;
            matches!(key, VK_LSHIFT | VK_RSHIFT).then_some(key)
        }
        VK_CONTROL => Some(if u32::from(event.Flags) & RI_KEY_E0 != 0 {
            VK_RCONTROL
        } else {
            VK_LCONTROL
        }),
        VK_MENU => Some(if u32::from(event.Flags) & RI_KEY_E0 != 0 {
            VK_RMENU
        } else {
            VK_LMENU
        }),
        key if (7..=0xFE).contains(&key) => Some(key),
        _ => None,
    }
}

pub fn focused_key(code: &str) -> Option<u16> {
    Some(match code {
        "ArrowDown" => VK_DOWN,
        "ArrowLeft" => VK_LEFT,
        "ArrowRight" => VK_RIGHT,
        "ArrowUp" => VK_UP,
        "Escape" => VK_ESCAPE,
        "Tab" => VK_TAB,
        "Backspace" => VK_BACK,
        "Enter" | "NumpadEnter" => VK_RETURN,
        "Space" => VK_SPACE,
        "Insert" => VK_INSERT,
        "Delete" => VK_DELETE,
        "Home" => VK_HOME,
        "End" => VK_END,
        "PageUp" => VK_PRIOR,
        "PageDown" => VK_NEXT,
        "ControlLeft" => VK_LCONTROL,
        "ControlRight" => VK_RCONTROL,
        "ShiftLeft" => VK_LSHIFT,
        "ShiftRight" => VK_RSHIFT,
        "AltLeft" => VK_LMENU,
        "AltRight" => VK_RMENU,
        "CapsLock" => VK_CAPITAL,
        "NumpadDecimal" => VK_DECIMAL,
        "NumpadAdd" => VK_ADD,
        "NumpadSubtract" => VK_SUBTRACT,
        "NumpadMultiply" => VK_MULTIPLY,
        "NumpadDivide" => VK_DIVIDE,
        _ => match code.as_bytes() {
            [b'K', b'e', b'y', letter @ b'A'..=b'Z'] => u16::from(*letter),
            [b'D', b'i', b'g', b'i', b't', digit @ b'0'..=b'9'] => u16::from(*digit),
            [b'N', b'u', b'm', b'p', b'a', b'd', digit @ b'0'..=b'9'] => {
                VK_NUMPAD0 + u16::from(*digit - b'0')
            }
            [b'F', ..] => {
                let number = code[1..].parse::<u16>().ok()?;
                if !(1..=24).contains(&number) {
                    return None;
                }
                VK_F1 + number - 1
            }
            _ => return None,
        },
    })
}

fn read_raw_keyboard(data: LPARAM) {
    let mut input = RAWINPUT::default();
    let mut bytes = size_of::<RAWINPUT>() as u32;
    let read = unsafe {
        GetRawInputData(
            data as _,
            RID_INPUT,
            (&mut input as *mut RAWINPUT).cast(),
            &mut bytes,
            size_of::<RAWINPUTHEADER>() as u32,
        )
    };
    if read == u32::MAX
        || read < (size_of::<RAWINPUTHEADER>() + size_of::<RAWKEYBOARD>()) as u32
        || input.header.dwType != RIM_TYPEKEYBOARD
    {
        return;
    }
    let key = unsafe { input.data.keyboard };
    if let Some(vk) = raw_key(key) {
        record(
            vk,
            u32::from(key.Flags) & RI_KEY_BREAK == 0,
            key.ExtraInformation as usize,
        );
    }
}

pub struct Hooks {
    keyboard: HHOOK,
    mouse: HHOOK,
}

impl Hooks {
    pub fn install(keyboard_fallback: bool) -> io::Result<Self> {
        let module = unsafe { GetModuleHandleW(std::ptr::null()) };
        let keyboard = if keyboard_fallback {
            let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), module, 0) };
            if hook.is_null() {
                return Err(io::Error::last_os_error());
            }
            hook
        } else {
            null_mut()
        };
        let mouse = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), module, 0) };
        if mouse.is_null() {
            let error = io::Error::last_os_error();
            if !keyboard.is_null() {
                unsafe { UnhookWindowsHookEx(keyboard) };
            }
            return Err(error);
        }
        Ok(Self { keyboard, mouse })
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        unsafe {
            if !self.keyboard.is_null() {
                UnhookWindowsHookEx(self.keyboard);
            }
            UnhookWindowsHookEx(self.mouse);
        }
    }
}

pub fn events(raw_keyboard: Option<&RawKeyboard>) -> Vec<Event> {
    let mut message = MSG::default();
    while unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) } != 0 {
        if message.message == WM_INPUT && raw_keyboard.is_some_and(|raw| raw.0 == message.hwnd) {
            read_raw_keyboard(message.lParam);
            unsafe {
                DefWindowProcW(
                    message.hwnd,
                    message.message,
                    message.wParam,
                    message.lParam,
                )
            };
        } else {
            unsafe { DispatchMessageW(&message) };
        }
    }
    EVENTS.with(|events| std::mem::take(&mut *events.borrow_mut()))
}

pub fn wait_for_events() {
    unsafe {
        MsgWaitForMultipleObjectsEx(0, std::ptr::null(), 5, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
    };
}

fn record(key: u16, down: bool, extra_info: usize) {
    EVENTS.with(|events| {
        events.borrow_mut().push(Event {
            key,
            down,
            at: Instant::now(),
            from_ptt: extra_info == PTT_INPUT_TAG,
        })
    });
}

unsafe extern "system" fn keyboard_hook(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let event = unsafe { &*(data as *const KBDLLHOOKSTRUCT) };
        if (7..=0xFE).contains(&event.vkCode) {
            match message as u32 {
                WM_KEYDOWN | WM_SYSKEYDOWN => record(event.vkCode as u16, true, event.dwExtraInfo),
                WM_KEYUP | WM_SYSKEYUP => record(event.vkCode as u16, false, event.dwExtraInfo),
                _ => {}
            }
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, message, data) }
}

unsafe extern "system" fn mouse_hook(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let event = unsafe { &*(data as *const MSLLHOOKSTRUCT) };
        let side = if event.mouseData >> 16 == 1 { 5 } else { 6 };
        match message as u32 {
            WM_LBUTTONDOWN => record(1, true, event.dwExtraInfo),
            WM_LBUTTONUP => record(1, false, event.dwExtraInfo),
            WM_RBUTTONDOWN => record(2, true, event.dwExtraInfo),
            WM_RBUTTONUP => record(2, false, event.dwExtraInfo),
            WM_MBUTTONDOWN => record(4, true, event.dwExtraInfo),
            WM_MBUTTONUP => record(4, false, event.dwExtraInfo),
            WM_XBUTTONDOWN => record(side, true, event.dwExtraInfo),
            WM_XBUTTONUP => record(side, false, event.dwExtraInfo),
            _ => {}
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, message, data) }
}

pub fn name(key: u16) -> String {
    match key {
        1 => "Левая кнопка мыши".into(),
        2 => "Правая кнопка мыши".into(),
        4 => "Средняя кнопка мыши".into(),
        5 => "Боковая кнопка мыши 1".into(),
        6 => "Боковая кнопка мыши 2".into(),
        _ => {
            let scan = unsafe { MapVirtualKeyW(u32::from(key), MAPVK_VK_TO_VSC_EX) };
            let extended = u32::from(scan >> 8 == 0xE0);
            let lparam = (((scan & 0xFF) << 16) | (extended << 24)) as i32;
            let mut buffer = [0; 64];
            let length =
                unsafe { GetKeyNameTextW(lparam, buffer.as_mut_ptr(), buffer.len() as i32) };
            if length > 0 {
                String::from_utf16_lossy(&buffer[..length as usize])
            } else {
                format!("Клавиша {key:#04X}")
            }
        }
    }
}

pub struct Output(Enigo);

impl Output {
    pub fn new() -> Result<Self, enigo::NewConError> {
        Enigo::new(&Settings {
            windows_dw_extra_info: Some(PTT_INPUT_TAG),
            ..Settings::default()
        })
        .map(Self)
    }

    pub fn send(&mut self, key: u16, down: bool) -> enigo::InputResult<()> {
        let direction = if down {
            Direction::Press
        } else {
            Direction::Release
        };
        match key {
            1 => self.0.button(Button::Left, direction),
            2 => self.0.button(Button::Right, direction),
            4 => self.0.button(Button::Middle, direction),
            5 => self.0.button(Button::Back, direction),
            6 => self.0.button(Button::Forward, direction),
            _ => self.0.key(Key::Other(u32::from(key)), direction),
        }
    }
    pub fn repeat(key: u16) -> Result<(), String> {
        // The primary connection owns the hold and sends the eventual release.
        let mut repeat = Enigo::new(&Settings {
            windows_dw_extra_info: Some(PTT_INPUT_TAG),
            release_keys_when_dropped: false,
            ..Settings::default()
        })
        .map_err(|error| error.to_string())?;
        repeat
            .key(Key::Other(u32::from(key)), Direction::Press)
            .map_err(|error| error.to_string())
    }
}

pub fn keyboard_repeat_timing() -> (Duration, Duration) {
    let mut delay = 1_u32;
    let mut speed = 31_u32;
    unsafe {
        SystemParametersInfoW(SPI_GETKEYBOARDDELAY, 0, (&mut delay as *mut u32).cast(), 0);
        SystemParametersInfoW(SPI_GETKEYBOARDSPEED, 0, (&mut speed as *mut u32).cast(), 0);
    }
    let delay = Duration::from_millis(250 * (u64::from(delay.min(3)) + 1));
    let repeats_per_second = 2.5 + 27.5 * f64::from(speed.min(31)) / 31.0;
    (delay, Duration::from_secs_f64(1.0 / repeats_per_second))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Binding, Capture, State};

    #[test]
    #[ignore = "requires an interactive Windows desktop and sends F24"]
    fn raw_keyboard_rebinds_and_receives_voice_gate_output() {
        let raw_keyboard =
            RawKeyboard::register().expect("register a native raw keyboard receiver");
        let now = Instant::now();
        let mut state = State {
            enabled: true,
            capture: Some(Capture {
                binding: Binding::Output,
                started: now,
            }),
            ..State::default()
        };
        // This stands in for a key event from another input source.
        let mut external = Enigo::new(&Settings::default()).expect("initialize external input");
        external
            .key(Key::F24, Direction::Click)
            .expect("send external F24");
        let mut output = Output::new().expect("initialize PTT output");
        for event in events(Some(&raw_keyboard))
            .into_iter()
            .filter(|event| event.down && !event.from_ptt)
        {
            state.on_press(event);
        }
        assert_eq!(state.output, VK_F24);
        assert!(state.capture.is_none());

        let now = Instant::now();
        state.last_audio = Some(now);
        state.last_loud = Some(now);
        state.update_output(&mut output, state.desired_output(now));
        let held = state.held;
        Output::repeat(VK_F24).expect("repeat F24 while held");
        state.update_output(
            &mut output,
            state.desired_output(now + Duration::from_secs(1)),
        );
        assert_eq!(held, Some(VK_F24), "{:?}", state.input_error);
        assert!(state.held.is_none(), "{:?}", state.input_error);
        let output: Vec<_> = events(Some(&raw_keyboard))
            .into_iter()
            .filter(|event| event.from_ptt)
            .map(|event| (event.key, event.down))
            .collect();
        assert_eq!(output, [(VK_F24, true), (VK_F24, true), (VK_F24, false)]);
    }
}
