//! Short "session finished" chime. The Windows notification sound is very quiet, so Miny
//! synthesises its own two-note chime (no asset files, no extra dependencies) and plays it from
//! memory at a clearly audible level.

const SAMPLE_RATE: u32 = 44_100;

/// Timbre of one chime variant.
#[derive(Clone, Copy)]
struct Style {
    first_hz: f32,
    second_hz: f32,
    /// Level of the 2nd harmonic relative to the fundamental (0 = pure sine).
    overtone: f32,
    /// Exponential decay rate per second (lower rings longer).
    decay: f32,
    attack_s: f32,
    peak: f32,
}

/// Mixes one decaying note into `out`, starting `start` seconds in.
fn add_note(out: &mut Vec<f32>, style: Style, start: f32, freq: f32, seconds: f32) {
    let offset = (SAMPLE_RATE as f32 * start) as usize;
    let samples = (SAMPLE_RATE as f32 * seconds) as usize;
    let attack = ((SAMPLE_RATE as f32 * style.attack_s) as usize).max(1);
    if out.len() < offset + samples {
        out.resize(offset + samples, 0.0);
    }
    for i in 0..samples {
        let t = i as f32 / SAMPLE_RATE as f32;
        let tau = std::f32::consts::TAU;
        let tone = (tau * freq * t).sin() + style.overtone * (tau * freq * 2.0 * t).sin();
        let decay = (-t * style.decay).exp();
        let fade_in = if i < attack {
            // Smooth (raised-cosine) attack: no click, no sharp edge.
            0.5 - 0.5 * (std::f32::consts::PI * i as f32 / attack as f32).cos()
        } else {
            1.0
        };
        out[offset + i] += tone * decay * fade_in;
    }
}

/// The chime: low, almost pure tones with a slow, rounded attack (soft on purpose).
const CHIME: Style = Style {
    first_hz: 523.3, // C5
    second_hz: 784.0, // G5
    overtone: 0.04,
    decay: 6.0,
    attack_s: 0.028,
    peak: 0.85,
};

/// The chime as a complete 16-bit mono PCM WAV file.
pub fn chime_wav() -> Vec<u8> {
    wav_for(CHIME)
}

fn wav_for(style: Style) -> Vec<u8> {
    let mut samples: Vec<f32> = Vec::new();
    add_note(&mut samples, style, 0.0, style.first_hz, 0.8);
    add_note(&mut samples, style, 0.2, style.second_hz, 0.7);
    // Normalise so the loudest sample hits the style's peak.
    let max = samples.iter().fold(0.0f32, |m, s| m.max(s.abs())).max(1e-6);
    let gain = style.peak / max;
    let pcm: Vec<u8> = samples
        .iter()
        .flat_map(|s| ((s * gain * f32::from(i16::MAX)) as i16).to_le_bytes())
        .collect();

    let data_len = pcm.len() as u32;
    let mut wav = Vec::with_capacity(44 + pcm.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes()); // byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(&pcm);
    wav
}

/// Play the chime asynchronously. No-op on other platforms.
pub fn play_finished() {
    #[cfg(windows)]
    {
        use std::sync::OnceLock;
        #[link(name = "winmm")]
        unsafe extern "system" {
            fn PlaySoundW(name: *const u16, module: *mut core::ffi::c_void, flags: u32) -> i32;
        }
        const SND_ASYNC: u32 = 0x0001;
        const SND_NODEFAULT: u32 = 0x0002;
        const SND_MEMORY: u32 = 0x0004;
        // The buffer must stay valid while an asynchronous sound plays, so it lives forever.
        static CHIME: OnceLock<Vec<u8>> = OnceLock::new();
        let wav = CHIME.get_or_init(chime_wav);
        // SAFETY: `wav` is a complete WAV image in a `'static` buffer; with SND_MEMORY the first
        // argument is a pointer to that image and the module handle may be null.
        let ok = unsafe {
            PlaySoundW(
                wav.as_ptr().cast::<u16>(),
                core::ptr::null_mut(),
                SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
            )
        };
        if ok == 0 {
            fallback_system_sound();
        }
    }
}

#[cfg(windows)]
fn fallback_system_sound() {
    #[link(name = "winmm")]
    unsafe extern "system" {
        fn PlaySoundW(name: *const u16, module: *mut core::ffi::c_void, flags: u32) -> i32;
    }
    const SND_ASYNC: u32 = 0x0001;
    const SND_NODEFAULT: u32 = 0x0002;
    const SND_ALIAS: u32 = 0x0001_0000;
    let wide: Vec<u16> = "Notification.Default"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: NUL-terminated UTF-16 string that outlives the call; null module handle for aliases.
    unsafe {
        PlaySoundW(
            wide.as_ptr(),
            core::ptr::null_mut(),
            SND_ALIAS | SND_ASYNC | SND_NODEFAULT,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Manual: `MINY_CHIME_OUT=<file.wav> cargo test -p ade-app dump_chime -- --ignored`.
    #[test]
    #[ignore]
    fn dump_chime() {
        if let Some(path) = std::env::var_os("MINY_CHIME_OUT") {
            std::fs::write(path, chime_wav()).unwrap();
        }
    }

    #[test]
    fn chime_is_a_valid_loud_short_wav() {
        let wav = chime_wav();
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..16], b"WAVEfmt ");
        let data_len = u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize;
        assert_eq!(wav.len(), 44 + data_len);
        let samples: Vec<i16> = wav[44..]
            .chunks(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect();
        let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap();
        assert!(peak > 26_000, "chime must be loud (peak {peak})");
        let seconds = samples.len() as f32 / SAMPLE_RATE as f32;
        assert!(seconds < 1.0, "chime must stay short ({seconds}s)");
        // Starts and ends near silence so there is no click.
        assert!(samples[0].unsigned_abs() < 100);
        assert!(samples[samples.len() - 1].unsigned_abs() < 2_500);
    }
}
