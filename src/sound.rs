use std::ptr::null_mut;

use windows_sys::Win32::Media::Audio::{PlaySoundA, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};

const SAMPLE_RATE: usize = 16_000;
const SAMPLES: usize = SAMPLE_RATE * 140 / 1000;
const HEADER: usize = 44;
const FADE_SAMPLES: usize = SAMPLE_RATE * 8 / 1000;

static ENABLED: [u8; HEADER + SAMPLES] = beep_wav(960);
static DISABLED: [u8; HEADER + SAMPLES] = beep_wav(480);

pub fn play_toggle(enabled: bool) {
    let tone = if enabled { &ENABLED } else { &DISABLED };
    // PlaySound keeps reading the buffer after this call. Both clips are static.
    unsafe {
        PlaySoundA(
            tone.as_ptr(),
            null_mut(),
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        )
    };
}

const fn beep_wav(frequency: usize) -> [u8; HEADER + SAMPLES] {
    let mut wav = [0; HEADER + SAMPLES];
    wav.first_chunk_mut::<4>().unwrap().copy_from_slice(b"RIFF");
    write_u32(&mut wav, 4, (HEADER + SAMPLES - 8) as u32);
    write_u32(&mut wav, 8, u32::from_le_bytes(*b"WAVE"));
    write_u32(&mut wav, 12, u32::from_le_bytes(*b"fmt "));
    write_u32(&mut wav, 16, 16); // PCM format chunk size
    write_u32(&mut wav, 20, 0x0001_0001); // PCM, one channel
    write_u32(&mut wav, 24, SAMPLE_RATE as u32);
    write_u32(&mut wav, 28, SAMPLE_RATE as u32); // One byte per sample
    write_u32(&mut wav, 32, 0x0008_0001); // One byte per frame, eight bits per sample
    write_u32(&mut wav, 36, u32::from_le_bytes(*b"data"));
    write_u32(&mut wav, 40, SAMPLES as u32);

    let mut index = 0;
    while index < SAMPLES {
        let phase = (index * frequency * 256 / SAMPLE_RATE % 256) as i32;
        let triangle = if phase < 128 { phase - 64 } else { 192 - phase };
        let distance = SAMPLES - 1 - index;
        let fade = if index < FADE_SAMPLES {
            index
        } else if distance < FADE_SAMPLES {
            distance
        } else {
            FADE_SAMPLES
        };
        wav[HEADER + index] = (128 + triangle * fade as i32 / (2 * FADE_SAMPLES as i32)) as u8;
        index += 1;
    }
    wav
}

const fn write_u32(wav: &mut [u8], offset: usize, value: u32) {
    let bytes = value.to_le_bytes();
    wav[offset] = bytes[0];
    wav[offset + 1] = bytes[1];
    wav[offset + 2] = bytes[2];
    wav[offset + 3] = bytes[3];
}
