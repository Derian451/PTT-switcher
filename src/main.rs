#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod input;
mod settings;
mod sound;
mod tray;

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use tauri::Manager;

const SILENCE: f32 = -90.0;
const AUDIO_TIMEOUT: Duration = Duration::from_millis(350);
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(8);

type Shared = Arc<Mutex<State>>;

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
enum Binding {
    Output,
    Toggle,
}

struct Capture {
    binding: Binding,
    started: Instant,
}

struct State {
    output: u16,
    toggle: u16,
    threshold: f32,
    release_ms: u64,
    repeat_keyboard: bool,
    tray_on_minimize: bool,
    tray_on_close: bool,
    enabled: bool,
    held: Option<u16>,
    capture: Option<Capture>,
    level: f32,
    last_audio: Option<Instant>,
    last_loud: Option<Instant>,
    audio_error: Option<String>,
    input_error: Option<String>,
    hook_error: Option<String>,
    focused_binding: Option<(u16, Instant)>,
    closing: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            output: 0x75, // F6
            toggle: 0x77, // F8
            threshold: -35.0,
            release_ms: 220,
            repeat_keyboard: false,
            tray_on_minimize: true,
            tray_on_close: false,
            enabled: false,
            held: None,
            capture: None,
            level: SILENCE,
            last_audio: None,
            last_loud: None,
            audio_error: None,
            input_error: None,
            hook_error: None,
            focused_binding: None,
            closing: false,
        }
    }
}

impl State {
    fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        self.last_loud = None;
        if enabled {
            self.input_error = None;
        }
    }

    fn audio_is_current(&self, now: Instant) -> bool {
        self.audio_error.is_none()
            && self
                .last_audio
                .is_some_and(|at| now.saturating_duration_since(at) < AUDIO_TIMEOUT)
    }

    fn desired_output(&self, now: Instant) -> Option<u16> {
        let within_hold = self.last_loud.is_some_and(|at| {
            now.saturating_duration_since(at) < Duration::from_millis(self.release_ms)
        });
        (self.enabled && self.capture.is_none() && self.audio_is_current(now) && within_hold)
            .then_some(self.output)
    }

    fn on_press(&mut self, event: input::Event) {
        if let Some(capture) = &self.capture {
            if event.at < capture.started {
                return;
            }
            match capture.binding {
                _ if event.key == 0x1B => {}
                Binding::Output if event.key != self.toggle => self.output = event.key,
                Binding::Toggle if event.key != self.output => self.toggle = event.key,
                _ => {
                    self.input_error = Some("Выберите другую кнопку для второй функции.".into());
                    return;
                }
            }
            self.capture = None;
            self.last_loud = None;
            self.input_error = None;
        } else if event.key == self.toggle
            && !self.focused_binding.is_some_and(|(key, at)| {
                key == event.key
                    && event.at.saturating_duration_since(at) < Duration::from_millis(150)
            })
        {
            self.set_enabled(!self.enabled);
        }
    }

    fn update_output(&mut self, output: &mut input::Output, desired: Option<u16>) {
        if desired == self.held {
            return;
        }
        if let Some(key) = self.held {
            if let Err(error) = output.send(key, false) {
                self.input_error = Some(format!("Не удалось отпустить кнопку: {error}"));
                self.set_enabled(false);
                return;
            }
            self.held = None;
        }
        if let Some(key) = desired {
            match output.send(key, true) {
                Ok(()) => self.held = Some(key),
                Err(error) => {
                    self.set_enabled(false);
                    self.input_error = Some(format!("Не удалось нажать кнопку: {error}"));
                }
            }
        }
    }
}

fn input_loop(shared: Shared) {
    let mut output = match input::Output::new() {
        Ok(output) => output,
        Err(error) => {
            shared.lock().unwrap().hook_error =
                Some(format!("Не удалось запустить библиотеку ввода: {error}"));
            return;
        }
    };
    let raw_keyboard = input::RawKeyboard::register();
    let _hooks = input::Hooks::install(raw_keyboard.is_err()).map_err(|error| {
        shared.lock().unwrap().hook_error =
            Some(format!("Не удалось подключить клавиатуру и мышь: {error}"));
    });
    let mut keys_down = [false; 256];
    let (repeat_delay, repeat_interval) = input::keyboard_repeat_timing();
    let mut next_repeat = None;
    loop {
        let events = input::events(raw_keyboard.as_ref().ok());
        {
            let mut state = shared.lock().unwrap();
            if state.closing {
                for _ in 0..3 {
                    state.update_output(&mut output, None);
                    if state.held.is_none() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                return;
            }

            let now = Instant::now();
            for event in events {
                if event.from_ptt {
                    continue;
                }
                let was_down = std::mem::replace(&mut keys_down[event.key as usize], event.down);
                if event.down && !was_down {
                    let was_enabled = state.enabled;
                    state.on_press(event);
                    if state.enabled != was_enabled {
                        sound::play_toggle(state.enabled);
                    }
                }
            }
            if state
                .capture
                .as_ref()
                .is_some_and(|capture| now.duration_since(capture.started) >= CAPTURE_TIMEOUT)
            {
                state.capture = None;
            }
            let desired = state
                .desired_output(now)
                .filter(|&key| state.held == Some(key) || !keys_down[key as usize]);
            let previous = state.held;
            state.update_output(&mut output, desired);
            match state.held {
                Some(key) if state.repeat_keyboard && key > 6 && desired == Some(key) => {
                    if previous != Some(key) || next_repeat.is_none() {
                        next_repeat = Some(now + repeat_delay);
                    } else if next_repeat.is_some_and(|at| now >= at) {
                        if let Err(error) = input::Output::repeat(key) {
                            state.input_error =
                                Some(format!("Не удалось повторить нажатие: {error}"));
                            state.set_enabled(false);
                            state.update_output(&mut output, None);
                        }
                        next_repeat = Some(now + repeat_interval);
                    }
                }
                _ => next_repeat = None,
            }
        }
        input::wait_for_events();
    }
}

struct App {
    shared: Shared,
    stream: Option<cpal::Stream>,
    worker: Option<JoinHandle<()>>,
    microphones: Vec<audio::Microphone>,
    selected_mic: Option<cpal::DeviceId>,
    list_error: Option<String>,
    settings_path: Option<PathBuf>,
    saved_settings: settings::Settings,
    pending_settings: Option<(settings::Settings, Instant)>,
    settings_error: Option<String>,
    tray_available: bool,
    tray_error: Option<String>,
}

impl App {
    fn new() -> std::io::Result<Self> {
        let settings_path = settings::path();
        let (loaded, settings_error) = match settings_path.as_deref().map(settings::load) {
            Some(Ok(settings)) => (settings, None),
            Some(Err(error)) => (
                settings::Settings::default(),
                Some(format!("Не удалось прочитать настройки: {error}")),
            ),
            None => (
                settings::Settings::default(),
                Some("Папка LOCALAPPDATA недоступна.".into()),
            ),
        };
        let mut state = State::default();
        loaded.apply(&mut state);
        let selected_mic = loaded.microphone.as_deref().and_then(|id| id.parse().ok());
        let saved_settings = settings::Settings::capture(&state, selected_mic.as_ref());
        let shared = Arc::new(Mutex::new(state));
        let worker_state = Arc::clone(&shared);
        let worker = thread::Builder::new()
            .name("ptt-input".into())
            .spawn(move || input_loop(worker_state))?;
        let mut app = Self {
            shared,
            stream: None,
            worker: Some(worker),
            microphones: Vec::new(),
            selected_mic,
            list_error: None,
            settings_path,
            saved_settings,
            pending_settings: None,
            settings_error,
            tray_available: false,
            tray_error: None,
        };
        app.refresh_microphones();
        app.restart_audio();
        Ok(app)
    }

    fn save_settings(&mut self, now: Instant, immediately: bool) {
        let Some(path) = self.settings_path.as_deref() else {
            return;
        };
        let current =
            settings::Settings::capture(&self.shared.lock().unwrap(), self.selected_mic.as_ref());
        if current == self.saved_settings {
            self.pending_settings = None;
            return;
        }
        if self
            .pending_settings
            .as_ref()
            .is_none_or(|(pending, _)| *pending != current)
        {
            self.pending_settings = Some((current.clone(), now + Duration::from_millis(350)));
        }
        if immediately
            || self
                .pending_settings
                .as_ref()
                .is_some_and(|(_, due)| now >= *due)
        {
            match settings::save(path, &current) {
                Ok(()) => {
                    self.saved_settings = current;
                    self.pending_settings = None;
                    self.settings_error = None;
                }
                Err(error) => {
                    self.settings_error = Some(format!("Не удалось сохранить настройки: {error}"));
                    self.pending_settings = Some((current, now + Duration::from_secs(3)));
                }
            }
        }
    }

    fn refresh_microphones(&mut self) {
        match audio::microphones() {
            Ok(microphones) => {
                self.microphones = microphones;
                self.list_error = None;
            }
            Err(error) => self.list_error = Some(error),
        }
    }

    fn restart_audio(&mut self) {
        {
            let mut state = self.shared.lock().unwrap();
            state.set_enabled(false);
            state.last_audio = None;
        }
        drop(self.stream.take());
        {
            let mut state = self.shared.lock().unwrap();
            state.last_audio = None;
            state.audio_error = None;
        }
        match audio::start(&self.shared, self.selected_mic.as_ref()) {
            Ok(stream) => self.stream = Some(stream),
            Err(error) => self.shared.lock().unwrap().audio_error = Some(error),
        }
    }
    fn shutdown(&mut self) {
        self.save_settings(Instant::now(), true);
        self.shared.lock().unwrap().closing = true;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    enabled: bool,
    held: bool,
    audio_ok: bool,
    level: f32,
    threshold: f32,
    release_ms: u64,
    repeat_keyboard: bool,
    output_name: String,
    toggle_name: String,
    capture: Option<Binding>,
    microphone: String,
    microphones: Vec<MicrophoneOption>,
    tray_available: bool,
    errors: Vec<String>,
    tray_on_minimize: bool,
    tray_on_close: bool,
}

#[derive(Serialize)]
struct MicrophoneOption {
    id: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum Action {
    Toggle,
    Refresh,
    Reconnect,
    Microphone { id: String },
    Threshold { value: f32 },
    Release { value: u64 },
    Repeat { enabled: bool },
    Capture { binding: Binding },
    FocusedKey { code: String },
    TrayOnMinimize { enabled: bool },
    TrayOnClose { enabled: bool },
}

#[tauri::command]
fn read_state(app: tauri::State<'_, Mutex<App>>) -> Snapshot {
    let mut app = app.lock().unwrap();
    let now = Instant::now();
    app.save_settings(now, false);
    let state = app.shared.lock().unwrap();
    let audio_ok = state.audio_is_current(now);
    let microphone = app
        .selected_mic
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default();
    let mut microphones = vec![MicrophoneOption {
        id: String::new(),
        name: "По умолчанию (Windows)".into(),
    }];
    microphones.extend(app.microphones.iter().map(|device| MicrophoneOption {
        id: device.id.to_string(),
        name: device.name.clone(),
    }));
    if !microphones.iter().any(|device| device.id == microphone) {
        microphones.push(MicrophoneOption {
            id: microphone.clone(),
            name: "Выбранный микрофон недоступен".into(),
        });
    }
    let mut errors: Vec<_> = [
        &app.list_error,
        &app.settings_error,
        &app.tray_error,
        &state.input_error,
        &state.hook_error,
    ]
    .into_iter()
    .flatten()
    .cloned()
    .collect();
    if !audio_ok {
        errors.push(
            state
                .audio_error
                .clone()
                .unwrap_or_else(|| "Ожидание данных с микрофона".into()),
        );
    }
    Snapshot {
        enabled: state.enabled,
        held: state.held.is_some(),
        audio_ok,
        level: if audio_ok { state.level } else { SILENCE },
        threshold: state.threshold,
        release_ms: state.release_ms,
        repeat_keyboard: state.repeat_keyboard,
        output_name: input::name(state.output),
        toggle_name: input::name(state.toggle),
        capture: state.capture.as_ref().map(|capture| capture.binding),
        microphone,
        microphones,
        tray_available: app.tray_available,
        errors,
        tray_on_minimize: state.tray_on_minimize,
        tray_on_close: state.tray_on_close,
    }
}

#[tauri::command]
fn control(action: Action, app: tauri::State<'_, Mutex<App>>) -> Result<(), String> {
    let mut app = app.lock().unwrap();
    match action {
        Action::Refresh => app.refresh_microphones(),
        Action::Reconnect => app.restart_audio(),
        Action::Microphone { id } => {
            let selected = if id.is_empty() {
                None
            } else {
                Some(
                    id.parse::<cpal::DeviceId>()
                        .map_err(|error| error.to_string())?,
                )
            };
            if app.selected_mic != selected {
                app.selected_mic = selected;
                app.restart_audio();
            }
        }
        action => {
            let mut state = app.shared.lock().unwrap();
            match action {
                Action::Toggle if state.capture.is_none() => {
                    let enabled = !state.enabled;
                    state.set_enabled(enabled);
                    drop(state);
                    sound::play_toggle(enabled);
                }
                Action::Threshold { value } => {
                    state.threshold = value.clamp(-80.0, -5.0);
                    state.last_loud = None;
                }
                Action::Release { value } => state.release_ms = value.clamp(30, 1000),
                Action::Repeat { enabled } => state.repeat_keyboard = enabled,
                Action::TrayOnMinimize { enabled } => state.tray_on_minimize = enabled,
                Action::TrayOnClose { enabled } => state.tray_on_close = enabled,
                Action::Capture { binding } if state.capture.is_none() => {
                    state.last_loud = None;
                    state.input_error = None;
                    state.capture = Some(Capture {
                        binding,
                        started: Instant::now(),
                    });
                }
                Action::FocusedKey { code } if state.capture.is_some() => {
                    if let Some(key) = input::focused_key(&code) {
                        let at = Instant::now();
                        state.on_press(input::Event {
                            key,
                            down: true,
                            at,
                            from_ptt: false,
                        });
                        state.focused_binding = Some((key, at));
                    }
                }
                _ => {}
            }
        }
    }
    app.save_settings(Instant::now(), false);
    Ok(())
}

fn main() -> tauri::Result<()> {
    let app = tauri::Builder::default()
        .setup(|tauri_app| {
            let mut app = App::new()?;
            match tray::install(tauri_app) {
                Ok(()) => app.tray_available = true,
                Err(error) => {
                    app.tray_error = Some(format!("Не удалось создать значок в трее: {error}"))
                }
            }
            tauri_app.manage(Mutex::new(app));
            Ok(())
        })
        .on_window_event(|window, event| {
            use tauri::WindowEvent;

            let is_close = match event {
                WindowEvent::CloseRequested { .. } => true,
                WindowEvent::Resized(_) if window.is_minimized().unwrap_or(false) => false,
                _ => return,
            };
            let Some(app) = window.try_state::<Mutex<App>>() else {
                return;
            };
            let should_hide = {
                let mut app = app.lock().unwrap();
                let enabled = {
                    let state = app.shared.lock().unwrap();
                    if is_close {
                        state.tray_on_close
                    } else {
                        state.tray_on_minimize
                    }
                };
                let hide = app.tray_available && enabled;
                if hide {
                    app.save_settings(Instant::now(), true);
                }
                hide
            };
            if should_hide && window.hide().is_ok() {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![read_state, control])
        .build(tauri::generate_context!())?;
    app.run(|handle, event| {
        if matches!(event, tauri::RunEvent::Exit) {
            let app = handle.state::<Mutex<App>>();
            app.lock().unwrap().shutdown();
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebinding_a_mouse_hotkey_preserves_enabled_state() {
        let now = Instant::now();
        let mut state = State {
            enabled: true,
            capture: Some(Capture {
                binding: Binding::Toggle,
                started: now,
            }),
            ..State::default()
        };
        state.on_press(input::Event {
            from_ptt: false,
            key: 5,
            down: true,
            at: now,
        });
        assert_eq!(state.toggle, 5);
        assert!(state.capture.is_none());
        assert!(state.enabled);
        state.on_press(input::Event {
            from_ptt: false,
            key: 5,
            down: true,
            at: now,
        });
        assert!(!state.enabled);
    }

    #[test]
    fn click_that_started_capture_does_not_become_the_binding() {
        let now = Instant::now();
        let mut state = State {
            capture: Some(Capture {
                binding: Binding::Output,
                started: now,
            }),
            ..State::default()
        };
        state.on_press(input::Event {
            from_ptt: false,
            key: 1,
            down: true,
            at: now - Duration::from_millis(1),
        });
        assert!(state.capture.is_some());
        assert_eq!(state.output, State::default().output);
        state.on_press(input::Event {
            from_ptt: false,
            key: 1,
            down: true,
            at: now,
        });
        assert!(state.capture.is_none());
        assert_eq!(state.output, 1);
    }

    #[test]
    fn holds_during_voice_and_short_pauses_then_releases() {
        let now = Instant::now();
        let state = State {
            enabled: true,
            last_audio: Some(now),
            last_loud: Some(now),
            ..State::default()
        };
        assert_eq!(state.desired_output(now), Some(state.output));
        assert_eq!(
            state.desired_output(now + Duration::from_millis(219)),
            Some(state.output)
        );
        assert_eq!(state.desired_output(now + Duration::from_millis(220)), None);
    }

    #[test]
    fn disabling_and_reenabling_requires_fresh_sound() {
        let now = Instant::now();
        let mut state = State {
            enabled: true,
            last_audio: Some(now),
            last_loud: Some(now),
            ..State::default()
        };
        state.set_enabled(false);
        assert_eq!(state.desired_output(now), None);
        state.set_enabled(true);
        assert_eq!(state.desired_output(now), None);
    }

    #[test]
    fn missing_audio_releases_even_with_long_hold() {
        let now = Instant::now();
        let state = State {
            enabled: true,
            release_ms: 1000,
            last_audio: Some(now),
            last_loud: Some(now),
            ..State::default()
        };
        assert_eq!(state.desired_output(now + AUDIO_TIMEOUT), None);
    }
}
