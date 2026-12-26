//! Packed PCM in RIFF and Matroska. Convert small playback blocks in
//! place. Eight-bit unsigned input expands backwards to avoid overlap.
#[derive(Clone, Copy)]
pub(super) enum Kind {
    Unsigned,
    Integer(usize, bool),
    Float32,
    Float64,
}
impl Kind {
    pub(super) fn new(bits: u64, big: bool, float: bool) -> Option<Self> {
        Some(match (bits, float) {
            (8, false) => Self::Unsigned,
            (16 | 24 | 32, false) => Self::Integer((bits / 8) as usize, big),
            (32, true) if !big => Self::Float32,
            (64, true) if !big => Self::Float64,
            _ => return None,
        })
    }
    pub(super) fn bytes(self) -> u32 {
        match self {
            Self::Unsigned => 1,
            Self::Integer(n, _) => n as u32,
            Self::Float32 => 4,
            Self::Float64 => 8,
        }
    }
    pub(super) fn convert(self, buf: &mut Vec<u8>) {
        let stride = self.bytes() as usize;
        let n = buf.len() / stride;
        match self {
            Self::Unsigned => {
                buf.resize(2 * n, 0);
                for i in (0..n).rev() {
                    buf[2 * i + 1] = buf[i] ^ 128;
                    buf[2 * i] = 0;
                }
            }
            Self::Integer(2, false) => {}
            Self::Integer(bytes, big) => {
                for i in 0..n {
                    let k = (i + 1) * bytes;
                    let pair = if big {
                        [buf[k - bytes + 1], buf[k - bytes]]
                    } else {
                        [buf[k - 2], buf[k - 1]]
                    };
                    buf[2 * i..2 * i + 2].copy_from_slice(&pair);
                }
            }
            Self::Float32 | Self::Float64 => {
                for i in 0..n {
                    let p = &buf[i * stride..][..stride];
                    let x = if stride == 4 {
                        f32::from_le_bytes(p.try_into().unwrap()) as f64
                    } else {
                        f64::from_le_bytes(p.try_into().unwrap())
                    };
                    let y = (x * 32768.).round_ties_even() as i16;
                    buf[i * 2..i * 2 + 2].copy_from_slice(&y.to_le_bytes());
                }
            }
        }
        buf.truncate(2 * n)
    }
}
#[test]
fn packed_endian_and_clipping() {
    for (kind, mut data) in [
        (Kind::Unsigned, vec![0, 128, 255]),
        (Kind::Integer(3, true), vec![128, 0, 8, 0, 0, 4, 127, 0, 33]),
        (
            Kind::Integer(4, false),
            vec![0, 0, 0, 128, 23, 0, 0, 0, 0, 0, 0, 127],
        ),
        (
            Kind::Float32,
            [-1.5f32, 0., 127. / 128.]
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect(),
        ),
    ] {
        kind.convert(&mut data);
        assert_eq!(data, [0, 128, 0, 0, 0, 127])
    }
}
