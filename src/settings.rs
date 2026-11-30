use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::State;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub output: u16,
    pub toggle: u16,
    pub threshold: f32,
    pub release_ms: u64,
    pub repeat_keyboard: bool,
    pub tray_on_minimize: bool,
    pub tray_on_close: bool,
    pub microphone: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self::capture(&State::default(), None)
    }
}

impl Settings {
    pub fn capture(state: &State, microphone: Option<&cpal::DeviceId>) -> Self {
        Self {
            output: state.output,
            toggle: state.toggle,
            threshold: state.threshold,
            release_ms: state.release_ms,
            repeat_keyboard: state.repeat_keyboard,
            tray_on_minimize: state.tray_on_minimize,
            tray_on_close: state.tray_on_close,
            microphone: microphone.map(ToString::to_string),
        }
    }

    pub fn apply(&self, state: &mut State) {
        let valid_key = |key| matches!(key, 1 | 2 | 4..=0xFE) && key != 0x1B;
        if valid_key(self.output) && valid_key(self.toggle) && self.output != self.toggle {
            state.output = self.output;
            state.toggle = self.toggle;
        }
        state.threshold = self.threshold.clamp(-80.0, -5.0);
        state.release_ms = self.release_ms.clamp(30, 1000);
        state.repeat_keyboard = self.repeat_keyboard;
        state.tray_on_minimize = self.tray_on_minimize;
        state.tray_on_close = self.tray_on_close;
    }
}

pub fn path() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|root| {
        PathBuf::from(root)
            .join("PTT Switcher")
            .join("settings.json")
    })
}

pub fn load(path: &Path) -> io::Result<Settings> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(error) => Err(error),
    }
}

pub fn save(path: &Path, settings: &Settings) -> io::Result<()> {
    fs::create_dir_all(path.parent().expect("settings file has a parent"))?;
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&temp, serde_json::to_vec_pretty(settings)?)?;
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_replace_existing_file() -> io::Result<()> {
        let path =
            std::env::temp_dir().join(format!("ptt-settings-test-{}.json", std::process::id()));
        let mut settings = Settings {
            output: 0x4B,
            toggle: 5,
            threshold: -41.0,
            release_ms: 360,
            repeat_keyboard: true,
            tray_on_minimize: false,
            tray_on_close: true,
            microphone: Some("saved-device-id".into()),
        };
        let verification = (|| {
            save(&path, &settings)?;
            assert!(load(&path)? == settings);
            settings.release_ms = 400;
            save(&path, &settings)?;
            let loaded = load(&path)?;
            assert!(loaded == settings);
            let mut state = State::default();
            loaded.apply(&mut state);
            assert_eq!(
                (state.output, state.toggle, state.release_ms),
                (0x4B, 5, 400)
            );
            assert!(state.repeat_keyboard);
            assert!(!state.tray_on_minimize);
            assert!(state.tray_on_close);
            assert!(!state.enabled);
            Ok(())
        })();
        let _ = fs::remove_file(path);
        verification
    }

    #[test]
    fn older_settings_keep_previous_window_behavior() -> serde_json::Result<()> {
        let settings: Settings = serde_json::from_str(r#"{"repeat_keyboard":true}"#)?;
        assert!(settings.tray_on_minimize);
        assert!(!settings.tray_on_close);
        assert!(settings.repeat_keyboard);
        Ok(())
    }
}
