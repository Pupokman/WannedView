//! Playback EQ for SDL's native-endian, interleaved PCM. All controls and
//! processing run on the playback thread. No lookahead or extra audio frames.
use crate::music::Format;
use std::cell::RefCell;
use std::f64::consts::{SQRT_2, TAU};

pub(crate) const HZ: [u16; 8] = [63, 125, 250, 500, 1000, 2000, 4000, 8000];
const MAX_CHANNELS: usize = 8;
const SCRATCH: usize = 16384;
const CEILING: f64 = 0.955; // -0.4 dBFS sample peak

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) enum Preset {
    #[default]
    Off,
    Speech,
    Bass,
    Night,
    Custom,
}

thread_local! {
    static PLAYER: RefCell<Effects> = RefCell::new(Effects::default());
}

pub(crate) fn configure(rate: i32, channels: u8, format: Format) {
    PLAYER.with_borrow_mut(|fx| {
        fx.rate = rate;
        fx.channels = channels as usize;
        fx.format = format;
        fx.rebuild(false);
    });
}

/// Clear both the EQ history and the dynamics envelope after a seek.
pub(crate) fn reset() {
    PLAYER.with_borrow_mut(|fx| fx.rebuild(false));
}

pub(crate) fn preset() -> Preset {
    PLAYER.with_borrow(|fx| fx.preset)
}

pub(crate) fn set_preset(preset: Preset) {
    PLAYER.with_borrow_mut(|fx| {
        if fx.preset != preset {
            fx.preset = preset;
            fx.rebuild(true);
        }
    });
}

pub(crate) fn bands() -> [i8; 8] {
    PLAYER.with_borrow(Effects::bands)
}

/// Set all gains in dB. Selecting another preset retains these manual values.
pub(crate) fn set_bands(db: [i8; 8]) {
    let db = db.map(|v| v.clamp(-9, 9));
    PLAYER.with_borrow_mut(|fx| {
        if fx.preset != Preset::Custom || fx.manual != db {
            fx.manual = db;
            fx.preset = Preset::Custom;
            fx.rebuild(true);
        }
    });
}

/// Emit only complete frames. The callback consumes each borrowed block
/// synchronously (SDL_QueueAudio copies it) and returns false on failure.
pub(crate) fn process(bytes: &[u8], emit: impl FnMut(&[u8]) -> bool) -> bool {
    PLAYER.with_borrow_mut(|fx| fx.process(bytes, emit))
}

#[derive(Clone, Copy, Default)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [[f64; 2]; MAX_CHANNELS],
}

impl Biquad {
    // RBJ biquads. The outside bands are monotone shelves, the middle
    // six are one-octave peaking sections. Use f64 even for S32 input.
    fn new(rate: f64, band: usize, db: i8) -> Self {
        let gain = 10f64.powf(db as f64 / 40.);
        let hz = HZ[band] as f64;
        let center = match band {
            0 => hz * SQRT_2,
            7 => hz / SQRT_2,
            _ => hz,
        };
        let (s, c) = (TAU * center / rate).sin_cos();
        let (plus, minus) = (gain + 1., gain - 1.);
        let beta = (2. * gain).sqrt() * s;
        let (b, a) = match band {
            0 => {
                let u = plus - minus * c;
                let v = plus + minus * c;
                (
                    [
                        gain * (u + beta),
                        2. * gain * (minus - plus * c),
                        gain * (u - beta),
                    ],
                    [v + beta, -2. * (minus + plus * c), v - beta],
                )
            }
            7 => {
                let u = plus + minus * c;
                let v = plus - minus * c;
                (
                    [
                        gain * (u + beta),
                        -2. * gain * (minus + plus * c),
                        gain * (u - beta),
                    ],
                    [v + beta, 2. * (minus - plus * c), v - beta],
                )
            }
            _ => {
                let alpha = s / (2. * SQRT_2);
                (
                    [1. + alpha * gain, -2. * c, 1. - alpha * gain],
                    [1. + alpha / gain, -2. * c, 1. - alpha / gain],
                )
            }
        };
        Self {
            b: b.map(|x| x / a[0]),
            a: [a[1] / a[0], a[2] / a[0]],
            ..Self::default()
        }
    }

    #[inline]
    fn apply(&mut self, frame: &mut [f64]) {
        for (x, z) in frame.iter_mut().zip(&mut self.z) {
            let y = self.b[0] * *x + z[0];
            z[0] = self.b[1] * *x - self.a[0] * y + z[1];
            z[1] = self.b[2] * *x - self.a[1] * y;
            if *x == 0. && z[0].abs() < 1e-24 && z[1].abs() < 1e-24 {
                *z = [0.; 2];
            }
            *x = y;
        }
    }
}

#[derive(Default)]
struct Bank {
    eq: [Biquad; 8],
    count: usize,
    night: bool,
    level: f64,
    attack: f64,
    release: f64,
}

impl Bank {
    fn apply(&mut self, frame: &mut [f64]) {
        for section in &mut self.eq[..self.count] {
            section.apply(frame);
        }
        if self.night {
            // Linked, soft-knee 2:1 compression near -15 dBFS, with
            // +2.4 dB for quiet passages. Do not normalize silent gaps.
            let p = peak(frame);
            let coeff = if p > self.level {
                self.attack
            } else {
                self.release
            };
            self.level += coeff * (p - self.level);
            if self.level < 1e-24 {
                self.level = 0.;
            }
            let x = self.level / 0.18;
            let gain = 1.32 / (1. + x * x).sqrt().sqrt();
            for sample in frame {
                *sample *= gain;
            }
        }
    }
}

fn peak(frame: &[f64]) -> f64 {
    frame.iter().fold(0., |p: f64, x| p.max(x.abs()))
}

struct Effects {
    rate: i32,
    channels: usize,
    format: Format,
    preset: Preset,
    manual: [i8; 8],
    current: Bank,
    previous: Bank,
    playing: bool,
    fade: usize,
    fade_len: usize,
    gain: f64,
    recovery: f64,
    scratch: [u8; SCRATCH],
}

impl Default for Effects {
    fn default() -> Self {
        Self {
            rate: 0,
            channels: 0,
            format: Format::Int16,
            preset: Preset::Off,
            manual: [0; 8],
            current: Bank::default(),
            previous: Bank::default(),
            playing: false,
            fade: 0,
            fade_len: 0,
            gain: 1.,
            recovery: 0.,
            scratch: [0; SCRATCH],
        }
    }
}

impl Effects {
    fn bands(&self) -> [i8; 8] {
        match self.preset {
            Preset::Off => [0; 8],
            Preset::Speech => [-4, -3, -1, 0, 1, 2, 2, 0],
            Preset::Bass => [4, 3, 1, 0, 0, 0, 0, 0],
            Preset::Night => [-4, -3, -1, 0, 1, 1, 0, -1],
            Preset::Custom => self.manual,
        }
    }

    fn rebuild(&mut self, smooth: bool) {
        let rate = self.rate as f64;
        let mut bank = Bank::default();
        if (8000..=192000).contains(&self.rate) && (1..=MAX_CHANNELS).contains(&self.channels) {
            for (band, db) in self.bands().into_iter().enumerate() {
                if db != 0 && (HZ[band] as f64) < rate * 0.5 {
                    bank.eq[bank.count] = Biquad::new(rate, band, db);
                    bank.count += 1;
                }
            }
            let speed = |seconds: f64| 1. - (-1. / (seconds * rate)).exp();
            bank.night = self.preset == Preset::Night;
            bank.attack = speed(0.003);
            bank.release = speed(0.180);
            self.recovery = speed(0.080);
        }
        self.previous = std::mem::replace(&mut self.current, bank);
        // Fade between two stable filters. Interpolating their coefficients
        // can become unstable, especially at high sample rates.
        if smooth && self.playing && self.current.count != 0 {
            self.fade_len = (rate * 0.012).round() as usize;
            self.fade = self.fade_len;
        } else {
            self.playing = false;
            self.fade = 0;
            self.gain = 1.;
        }
    }

    fn process(&mut self, bytes: &[u8], mut emit: impl FnMut(&[u8]) -> bool) -> bool {
        if self.current.count == 0 {
            self.playing |= !bytes.is_empty();
            return emit(bytes);
        }
        let width = if self.format == Format::Int16 { 2 } else { 4 };
        let stride = width * self.channels;
        if bytes.len() % stride != 0 {
            return false;
        }
        self.playing |= !bytes.is_empty();
        for block in bytes.chunks(SCRATCH / stride * stride) {
            let out = &mut self.scratch[..block.len()];
            for (src, dst) in block.chunks_exact(stride).zip(out.chunks_exact_mut(stride)) {
                let mut raw = [0.; MAX_CHANNELS];
                for (x, word) in raw.iter_mut().zip(src.chunks_exact(width)) {
                    *x = match self.format {
                        Format::Int16 => {
                            i16::from_ne_bytes(word.try_into().unwrap()) as f64 / 32768.
                        }
                        Format::Int32 => {
                            i32::from_ne_bytes(word.try_into().unwrap()) as f64 / 2147483648.
                        }
                        Format::Float => {
                            let v = f32::from_ne_bytes(word.try_into().unwrap());
                            if v.is_finite() {
                                v.clamp(-16., 16.) as f64
                            } else {
                                0.
                            }
                        }
                    };
                }
                let mut mixed = raw;
                let frame = &mut mixed[..self.channels];
                self.current.apply(frame);
                if self.fade != 0 {
                    self.previous.apply(&mut raw[..self.channels]);
                    let dry = self.fade as f64 / self.fade_len as f64;
                    for (x, old) in frame.iter_mut().zip(raw) {
                        *x += dry * (old - *x);
                    }
                    self.fade -= 1;
                }
                // Zero-delay linked limiter. One gain preserves the spatial
                // image and never mixes signals across speakers.
                let max = peak(frame);
                self.gain += self.recovery * (1. - self.gain);
                if max * self.gain > CEILING {
                    self.gain = CEILING / max;
                }
                for (x, word) in frame.iter().zip(dst.chunks_exact_mut(width)) {
                    let x = x * self.gain;
                    match self.format {
                        Format::Int16 => {
                            word.copy_from_slice(&((x * 32768.).round() as i16).to_ne_bytes())
                        }
                        Format::Int32 => {
                            word.copy_from_slice(&((x * 2147483648.).round() as i32).to_ne_bytes())
                        }
                        Format::Float => word.copy_from_slice(&(x as f32).to_ne_bytes()),
                    }
                }
            }
            if !emit(out) {
                return false;
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(input: &[u8]) -> Vec<u8> {
        let mut output = Vec::with_capacity(input.len());
        assert!(process(input, |block| {
            output.extend_from_slice(block);
            true
        }));
        assert_eq!(output.len(), input.len());
        output
    }

    fn floats(raw: &[u8]) -> impl Iterator<Item = f32> + '_ {
        raw.chunks_exact(4)
            .map(|s| f32::from_ne_bytes(s.try_into().unwrap()))
    }

    #[test]
    fn disabled_or_flat_preserves_every_byte_and_pointer() {
        let source: Vec<u8> = (0u8..=255).cycle().take(3 * SCRATCH).collect();
        for format in [Format::Int16, Format::Int32, Format::Float] {
            configure(48000, 6, format);
            for mode in [Preset::Off, Preset::Custom] {
                set_preset(Preset::Bass);
                set_preset(mode);
                let mut calls = 0;
                assert!(process(&source, |block| {
                    calls += 1;
                    assert_eq!(block.as_ptr(), source.as_ptr());
                    assert_eq!(block, source);
                    true
                }));
                assert_eq!(calls, 1);
                assert!(!process(&source, |_| false));
            }
        }
    }

    fn tone(preset: Preset, hz: f64, level: f64) -> f64 {
        configure(48000, 1, Format::Float);
        set_preset(preset);
        let input: Vec<u8> = (0..24000)
            .flat_map(|i| ((level * (i as f64 * TAU * hz / 48000.).sin()) as f32).to_ne_bytes())
            .collect();
        let output = collect(&input);
        let power = floats(&output)
            .skip(12000)
            .map(|x| (x as f64).powi(2))
            .sum::<f64>();
        (power / 6000.).sqrt() / level
    }

    #[test]
    fn presets_shape_the_expected_bands_and_night_reduces_dynamics() {
        assert!(tone(Preset::Bass, 60., 0.05) > 1.35);
        assert!((tone(Preset::Bass, 1800., 0.05) - 1.).abs() < 0.03);
        assert!(tone(Preset::Speech, 80., 0.05) < 0.82);
        assert!(tone(Preset::Speech, 2400., 0.05) > 1.18);
        assert!(tone(Preset::Night, 1000., 0.015) > 1.15);
        assert!(tone(Preset::Night, 1000., 0.85) < 0.85);
    }

    #[test]
    fn surround_limiter_preserves_channels_balance_and_headroom() {
        configure(48000, 8, Format::Float);
        set_bands([9; 8]);
        let input: Vec<u8> = [1f32, -0.5, 0., 0., 0., 0., 0., 0.]
            .repeat(2048)
            .into_iter()
            .flat_map(f32::to_ne_bytes)
            .collect();
        let result: Vec<_> = floats(&collect(&input)).collect();
        let mut loudest = 0f32;
        for frame in result.chunks_exact(8) {
            assert_eq!(frame[0], -2. * frame[1]);
            assert!(frame[2..].iter().all(|&v| v == 0.));
            loudest = loudest.max(frame[0].abs());
        }
        assert!((loudest as f64 - CEILING).abs() < 1e-6);
        configure(44100, 6, Format::Int16);
        let input: Vec<u8> = [0i16, 0, 5000, 0, 0, 0]
            .repeat(2048)
            .into_iter()
            .flat_map(i16::to_ne_bytes)
            .collect();
        let result = collect(&input);
        assert!(result
            .chunks_exact(12)
            .all(|s| s[..4] == [0; 4] && s[6..] == [0; 6]));
        assert!(result.iter().any(|&x| x != 0));
    }

    #[test]
    fn int32_keeps_low_bits_and_filter_state_across_blocks() {
        configure(192000, 2, Format::Int32);
        set_preset(Preset::Bass);
        let input: Vec<u8> = (0..9000)
            .flat_map(|i| [i % 1023 - 512, 0i32])
            .flat_map(i32::to_ne_bytes)
            .collect();
        let expected = collect(&input);
        assert!(expected.iter().any(|&b| b != 0));
        reset();
        let mut actual = Vec::new();
        for block in input.chunks(8 * 37) {
            actual.extend(collect(block));
        }
        assert_eq!(actual, expected);
        reset();
        assert_eq!(collect(&[0; 80]), [0; 80]);
    }

    #[test]
    fn bounded_controls_low_rate_and_non_finite_input() {
        configure(8000, 1, Format::Float);
        set_bands([-30, 30, 0, 0, 0, 0, 8, -8]);
        assert_eq!(preset(), Preset::Custom);
        assert_eq!(bands(), [-9, 9, 0, 0, 0, 0, 8, -8]);
        let raw: Vec<u8> = [f32::NAN, f32::NEG_INFINITY, f32::INFINITY, f32::MAX, 0.125]
            .into_iter()
            .flat_map(f32::to_ne_bytes)
            .collect();
        let output = collect(&raw);
        assert!(floats(&output).all(|x| x.is_finite() && x.abs() < 1.));
        assert_eq!(&output[..12], &[0; 12]);
        set_preset(Preset::Night);
        set_preset(Preset::Custom);
        assert_eq!(bands(), [-9, 9, 0, 0, 0, 0, 8, -8]);
        assert!(!process(&[1, 2, 3], |_| panic!("truncated frame")));
        let mut calls = 0;
        assert!(!process(&[1; 2 * SCRATCH], |_| {
            calls += 1;
            false
        }));
        assert_eq!(calls, 1);
    }
}
