//! Sun/NeXT AU. Header fields and samples are big endian. A file may
//! declare an unknown payload size and carry a free-form annotation.
use super::Format;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

const MAX_INPUT: usize = 64 * 1024;

#[derive(Clone, Copy)]
enum Codec {
    MuLaw,
    ALaw,
    S8,
    S16,
    S24,
    S32,
    F32,
    F64,
}

impl Codec {
    fn parse(code: u32) -> Option<(Self, usize, &'static str)> {
        Some(match code {
            1 => (Self::MuLaw, 1, "AU G.711 µ-law"),
            27 => (Self::ALaw, 1, "AU G.711 A-law"),
            2 => (Self::S8, 1, "AU PCM 8"),
            3 => (Self::S16, 2, "AU PCM 16"),
            4 => (Self::S24, 3, "AU PCM 24"),
            5 => (Self::S32, 4, "AU PCM 32"),
            6 => (Self::F32, 4, "AU Float 32"),
            7 => (Self::F64, 8, "AU Float 64"),
            _ => return None,
        })
    }
}

// G.711 expands an encoded sign, segment and mantissa to signed linear PCM.
const fn law_table(mu: bool) -> [i16; 256] {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let code = i as i32 ^ if mu { 0xff } else { 0x55 };
        let segment = (code >> 4) & 7;
        let mantissa = code & 15;
        let magnitude = if mu {
            ((mantissa * 8 + 132) << segment) - 132
        } else if segment == 0 {
            mantissa * 16 + 8
        } else {
            (mantissa * 16 + 264) << (segment - 1)
        };
        let negative = (code & 128 != 0) == mu;
        table[i] = if negative { -magnitude } else { magnitude } as i16;
        i += 1;
    }
    table
}
const MU_LAW: [i16; 256] = law_table(true);
const A_LAW: [i16; 256] = law_table(false);

fn label(codec: &str, annotation: &[u8]) -> String {
    let mut label = codec.to_owned();
    let text = annotation.split(|&b| b == 0).next().unwrap_or_default();
    let Ok(text) = std::str::from_utf8(text) else {
        return label;
    };
    for key in ["Artist", "Title"] {
        let value = text
            .lines()
            .filter_map(|line| line.split_once('='))
            .find_map(|(k, v)| {
                (k.trim().eq_ignore_ascii_case(key) && !v.trim().is_empty()).then(|| v.trim())
            });
        if let Some(value) = value {
            label.push_str(" · ");
            label.extend(value.chars().filter(|c| !c.is_control()).take(96));
        }
    }
    label
}

pub(super) struct Audio {
    file: File,
    offset: u64,
    frames: u64,
    position: u64,
    codec: Codec,
    width: usize,
    input: Vec<u8>,
    pcm: Vec<i16>,
    wide: Vec<u8>,
    pub(super) name: String,
    pub(super) rate: u32,
    pub(super) channels: usize,
    pub(super) format: Format,
}

impl Audio {
    pub(super) fn open(path: &Path, high: bool) -> Option<Self> {
        let mut file = File::open(path).ok()?;
        let mut header = [0; 24];
        file.read_exact(&mut header).ok()?;
        if &header[..4] != b".snd" {
            return None;
        }
        let field = |i: usize| u32::from_be_bytes(header[i..i + 4].try_into().unwrap());
        let offset = u64::from(field(4));
        let available = file.metadata().ok()?.len().checked_sub(offset)?;
        let bytes = match field(8) {
            u32::MAX => available,
            len => u64::from(len),
        };
        let (codec, width, name) = Codec::parse(field(12))?;
        let rate = field(16);
        let channels = field(20) as usize;
        if offset < 24
            || bytes == 0
            || bytes > available
            || !(1..=8).contains(&channels)
            || !(1..=384000).contains(&rate)
        {
            return None;
        }
        let stride = (channels * width) as u64;
        if bytes % stride != 0 {
            return None;
        }
        let mut info = [0; 4096];
        let n = (offset - 24).min(info.len() as u64) as usize;
        file.read_exact(&mut info[..n]).ok()?;
        file.seek(SeekFrom::Start(offset)).ok()?;
        let format = match (high, codec) {
            (true, Codec::S24 | Codec::S32) => Format::Int32,
            (true, Codec::F32 | Codec::F64) => Format::Float,
            _ => Format::Int16,
        };
        // At most ~31 ms and 64 KiB per read, independent of file size.
        let capacity = (rate as usize)
            .div_ceil(32)
            .min(MAX_INPUT / stride as usize)
            * channels;
        let narrow = format == Format::Int16;
        Some(Self {
            file,
            offset,
            frames: bytes / stride,
            position: 0,
            codec,
            width,
            input: vec![0; capacity * width],
            pcm: vec![0; if narrow { capacity } else { 0 }],
            wide: vec![0; if narrow { 0 } else { capacity * 4 }],
            name: label(name, &info[..n]),
            rate,
            channels,
            format,
        })
    }

    pub(super) fn duration(&self) -> f64 {
        self.frames as f64 / self.rate as f64
    }

    pub(super) fn seek(&mut self, seconds: f64) -> bool {
        if !seconds.is_finite() {
            return false;
        }
        let frame = ((seconds * self.rate as f64).round() as u64).min(self.frames);
        let offset = self.offset + frame * (self.channels * self.width) as u64;
        if self.file.seek(SeekFrom::Start(offset)).is_err() {
            return false;
        }
        self.position = frame;
        true
    }

    fn read(&mut self) -> Result<usize, ()> {
        let stride = self.channels * self.width;
        let frames = (self.frames - self.position).min((self.input.len() / stride) as u64);
        let samples = frames as usize * self.channels;
        self.file
            .read_exact(&mut self.input[..samples * self.width])
            .map_err(|_| ())?;
        self.position += frames;
        Ok(samples)
    }

    pub(super) fn block(&mut self) -> Result<Option<&mut [i16]>, ()> {
        if self.format != Format::Int16 {
            return Err(());
        }
        let count = self.read()?;
        if count == 0 {
            return Ok(None);
        }
        let pcm = &mut self.pcm[..count];
        let input = &self.input[..count * self.width];
        match self.codec {
            Codec::MuLaw | Codec::ALaw => {
                let table = if matches!(self.codec, Codec::MuLaw) {
                    &MU_LAW
                } else {
                    &A_LAW
                };
                for (dst, &src) in pcm.iter_mut().zip(input) {
                    *dst = table[src as usize];
                }
            }
            Codec::S8 => {
                for (dst, &src) in pcm.iter_mut().zip(input) {
                    *dst = (src as i16) << 8;
                }
            }
            Codec::S16 | Codec::S24 | Codec::S32 => {
                for (dst, src) in pcm.iter_mut().zip(input.chunks_exact(self.width)) {
                    *dst = i16::from_be_bytes([src[0], src[1]]);
                }
            }
            Codec::F32 | Codec::F64 => {
                for (dst, src) in pcm.iter_mut().zip(input.chunks_exact(self.width)) {
                    *dst = (float(src) * 32768.).round_ties_even() as i16;
                }
            }
        }
        Ok(Some(pcm))
    }

    pub(super) fn wide_block(&mut self, volume: i32) -> Result<Option<&[u8]>, ()> {
        if self.format == Format::Int16 {
            return Err(());
        }
        let count = self.read()?;
        if count == 0 {
            return Ok(None);
        }
        let output = &mut self.wide[..count * 4];
        let input = &self.input[..count * self.width];
        if volume == 0 {
            output.fill(0);
        } else if self.format == Format::Float {
            let gain = volume as f64 / 100.;
            for (dst, src) in output
                .chunks_exact_mut(4)
                .zip(input.chunks_exact(self.width))
            {
                let x = (float(src) * gain).clamp(-1., 1.) as f32;
                dst.copy_from_slice(&x.to_ne_bytes());
            }
        } else {
            for (dst, src) in output
                .chunks_exact_mut(4)
                .zip(input.chunks_exact(self.width))
            {
                // Left-justify signed 24-bit PCM without losing any low bits.
                let x =
                    i32::from_be_bytes([src[0], src[1], src[2], src.get(3).copied().unwrap_or(0)]);
                let x = if volume == 100 {
                    x
                } else {
                    (x as i64 * volume as i64 / 100) as i32
                };
                dst.copy_from_slice(&x.to_ne_bytes());
            }
        }
        Ok(Some(output))
    }
}

fn float(src: &[u8]) -> f64 {
    let x = if src.len() == 4 {
        f32::from_be_bytes(src.try_into().unwrap()) as f64
    } else {
        f64::from_be_bytes(src.try_into().unwrap())
    };
    if x.is_finite() {
        x
    } else {
        0.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
    };

    struct Fixture(PathBuf);
    impl Fixture {
        fn new(header: [u32; 5], payload: &[u8]) -> Self {
            static ID: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "wv-{}-{}.au",
                std::process::id(),
                ID.fetch_add(1, Ordering::Relaxed)
            ));
            let mut file = b".snd".to_vec();
            file.extend(header.into_iter().flat_map(u32::to_be_bytes));
            file.extend_from_slice(payload);
            fs::write(&path, file).unwrap();
            Self(path)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    #[test]
    fn g711_sign_segments_and_signed_pcm() {
        for (code, bytes, expected) in [
            (1, [0, 0x7f, 0x80, 0xff], [-32124, 0, 32124, 0]),
            (27, [0x2a, 0x55, 0xaa, 0xd5], [-32256, -8, 32256, 8]),
            (2, [0x80, 0xff, 0, 0x7f], [i16::MIN, -256, 0, 32512]),
        ] {
            let f = Fixture::new([24, u32::MAX, code, 8000, 1], &bytes);
            let mut a = Audio::open(&f.0, true).unwrap();
            assert_eq!(a.block().unwrap().unwrap(), expected);
            assert!(a.block().unwrap().is_none());
        }
    }

    #[test]
    fn wide_pcm_seek_and_bounded_reads() {
        let mut input = vec![0; 8192];
        input[..15].copy_from_slice(b"Title=Example\n\0");
        // More than one read at the maximum rate. Eight channels stay interleaved.
        for n in 0..5000i32 * 8 {
            input.extend_from_slice(&(n - 10000).to_be_bytes()[1..]);
        }
        let f = Fixture::new([24 + 8192, u32::MAX, 4, 384000, 8], &input);
        let mut a = Audio::open(&f.0, true).unwrap();
        assert!(a.name.contains("Example"));
        assert_eq!(a.format, Format::Int32);
        assert!(a.input.len() <= MAX_INPUT);
        assert_eq!(a.duration(), 5000. / 384000.);
        let mut samples = 0;
        while let Some(block) = a.wide_block(100).unwrap() {
            for word in block.chunks_exact(4) {
                let value = i32::from_ne_bytes(word.try_into().unwrap());
                assert_eq!(value, (samples - 10000) << 8);
                samples += 1;
            }
        }
        assert_eq!(samples, 5000 * 8);
        assert!(a.seek(4999. / 384000.));
        let tail = a.wide_block(50).unwrap().unwrap();
        assert_eq!(tail.len(), 8 * 4);
        assert_eq!(
            i32::from_ne_bytes(tail[..4].try_into().unwrap()),
            (4999 * 8 - 10000) << 7
        );
        assert!(!a.seek(f64::NAN));
        assert!(a.seek(-1.));
        assert!(a.wide_block(0).unwrap().unwrap().iter().all(|&v| v == 0));
        assert!(a.seek(1234.));
        assert!(a.wide_block(100).unwrap().is_none());
    }

    #[test]
    fn float_and_32_bit_fallback() {
        let data: Vec<_> = [0.5f64, -0.25, f64::NAN, f64::INFINITY, 2.]
            .into_iter()
            .flat_map(f64::to_be_bytes)
            .collect();
        let f = Fixture::new([24, 40, 7, 48000, 1], &data);
        let mut a = Audio::open(&f.0, true).unwrap();
        assert_eq!(a.format, Format::Float);
        let actual: Vec<_> = a
            .wide_block(100)
            .unwrap()
            .unwrap()
            .chunks_exact(4)
            .map(|word| f32::from_ne_bytes(word.try_into().unwrap()))
            .collect();
        assert_eq!(actual, [0.5, -0.25, 0., 0., 1.]);
        let mut a = Audio::open(&f.0, false).unwrap();
        assert_eq!(a.block().unwrap().unwrap(), [16384, -8192, 0, 0, 32767]);
        let raw = 0x12345678i32;
        let f = Fixture::new([24, 4, 5, 44100, 1], &raw.to_be_bytes());
        let mut a = Audio::open(&f.0, true).unwrap();
        assert_eq!(a.wide_block(100).unwrap().unwrap(), raw.to_ne_bytes());
        let mut a = Audio::open(&f.0, false).unwrap();
        assert_eq!(a.block().unwrap().unwrap(), [0x1234]);
    }

    #[test]
    fn reject_bad_offsets_lengths_codecs_and_channel_counts() {
        for fields in [
            [23, 4, 3, 48000, 1],
            [u32::MAX, 4, 3, 48000, 1],
            [24, 5, 3, 48000, 1],
            [24, 0, 3, 48000, 1],
            [24, 3, 3, 48000, 1],
            [24, 4, 8, 48000, 1],
            [24, 4, 3, 0, 1],
            [24, 4, 3, 48000, 0],
            [24, 4, 3, 48000, u32::MAX],
        ] {
            let f = Fixture::new(fields, &[0; 4]);
            assert!(Audio::open(&f.0, true).is_none(), "{fields:?}");
        }
        let f = Fixture::new([24, 2, 3, 48000, 1], &[0xff, 0xfd, 1, 2]);
        let mut a = Audio::open(&f.0, true).unwrap();
        assert_eq!(a.block().unwrap().unwrap(), [-3]);
        assert!(a.block().unwrap().is_none());
    }
}
