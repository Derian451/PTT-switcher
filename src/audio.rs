use cpal::{
    Device, DeviceId, ErrorKind, FromSample, Sample, SampleFormat, SizedSample, Stream,
    SupportedStreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

use crate::{SILENCE, Shared, State};

pub struct Microphone {
    pub id: DeviceId,
    pub name: String,
}

pub fn microphones() -> Result<Vec<Microphone>, String> {
    let devices = cpal::default_host()
        .input_devices()
        .map_err(|error| format!("Не удалось получить список микрофонов: {error}"))?;
    Ok(devices
        .enumerate()
        .filter_map(|(index, device)| {
            let id = device.id().ok()?;
            let name = device
                .description()
                .map(|description| description.name().to_owned())
                .unwrap_or_else(|_| format!("Микрофон {}", index + 1));
            Some(Microphone { id, name })
        })
        .collect())
}

pub fn start(shared: &Shared, selected: Option<&DeviceId>) -> Result<Stream, String> {
    let host = cpal::default_host();
    let device = match selected {
        Some(id) => host
            .device_by_id(id)
            .ok_or("Выбранный микрофон недоступен."),
        None => host
            .default_input_device()
            .ok_or("Windows не обнаружила микрофон по умолчанию."),
    }?;
    let config = device
        .default_input_config()
        .map_err(|error| format!("Не удалось получить настройки микрофона: {error}"))?;
    let stream = match config.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, &config, shared),
        SampleFormat::F64 => build::<f64>(&device, &config, shared),
        SampleFormat::I8 => build::<i8>(&device, &config, shared),
        SampleFormat::I16 => build::<i16>(&device, &config, shared),
        SampleFormat::I24 => build::<cpal::I24>(&device, &config, shared),
        SampleFormat::I32 => build::<i32>(&device, &config, shared),
        SampleFormat::I64 => build::<i64>(&device, &config, shared),
        SampleFormat::U8 => build::<u8>(&device, &config, shared),
        SampleFormat::U16 => build::<u16>(&device, &config, shared),
        SampleFormat::U32 => build::<u32>(&device, &config, shared),
        SampleFormat::U64 => build::<u64>(&device, &config, shared),
        format => return Err(format!("Неподдерживаемый формат микрофона: {format}")),
    }
    .map_err(|error| format!("Не удалось открыть микрофон: {error}"))?;
    stream
        .play()
        .map_err(|error| format!("Не удалось запустить микрофон: {error}"))?;
    Ok(stream)
}

fn build<T>(
    device: &Device,
    config: &SupportedStreamConfig,
    shared: &Shared,
) -> Result<Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let readings = Arc::clone(shared);
    let errors = Arc::clone(shared);
    device.build_input_stream(
        config.config(),
        move |samples: &[T], _| {
            if samples.is_empty() {
                return;
            }
            let power: f32 = samples
                .iter()
                .map(|&sample| {
                    let normalized = f32::from_sample(sample);
                    normalized * normalized
                })
                .sum::<f32>()
                / samples.len() as f32;
            let level = (10.0 * power.log10()).clamp(SILENCE, 0.0);
            let now = Instant::now();
            // WASAPI still owns this buffer until the callback returns.
            if let Ok(mut state) = readings.try_lock() {
                state.level = level;
                state.last_audio = Some(now);
                if state.enabled && state.capture.is_none() && level >= state.threshold {
                    state.last_loud = Some(now);
                }
            }
        },
        move |error| {
            capture_error(&errors, error);
        },
        None,
    )
}

fn capture_error(shared: &Mutex<State>, error: cpal::Error) {
    // WASAPI can report a discontinuity and then deliver the next buffer normally.
    if error.kind() == ErrorKind::Xrun {
        return;
    }
    let mut state = shared.lock().unwrap();
    state.set_enabled(false);
    state.audio_error = Some(format!("Ошибка микрофона: {error}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_discontinuity_keeps_ptt_enabled() {
        let state = Mutex::new(State {
            enabled: true,
            ..State::default()
        });
        capture_error(&state, ErrorKind::Xrun.into());
        {
            let state = state.lock().unwrap();
            assert!(state.enabled);
            assert!(state.audio_error.is_none());
        }
        capture_error(&state, ErrorKind::DeviceNotAvailable.into());
        let state = state.lock().unwrap();
        assert!(!state.enabled);
        assert!(state.audio_error.is_some());
    }
}
