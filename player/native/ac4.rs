//! AC-4 sync streams and MP4 samples. Limit this path to checked
//! mono/stereo presentations at their native 44.1/48 kHz rate.
use super::*;
use oxideav_ac4::{sync, toc};
pub(super) fn info(data: &[u8]) -> Option<(u32, u32, u32)> {
    let raw = if matches!(data.get(..2)?, [0xac, 0x40 | 0x41]) {
        let frame = sync::parse_sync_frame_at_start(data)?;
        if frame.crc_valid == Some(false) || frame.total_len != data.len() {
            return None;
        }
        frame.payload
    } else {
        data
    };
    let i = toc::parse_ac4_toc(raw).ok()?;
    if !matches!(i.channels, 1 | 2)
        || !(1..=4096).contains(&i.frame_length)
        || !matches!(i.sample_rate, 44100 | 48000)
    {
        return None;
    }
    Some((data.len() as u32, i.sample_rate, i.frame_length))
}
pub(super) fn parse(file: &mut File, len: u64) -> Option<AudioSpec> {
    let mut input = std::io::BufReader::new(file);
    let mut idx = Index::default();
    let mut pos = 0;
    let mut bytes = Vec::new();
    while pos < len {
        bytes.resize(4, 0);
        input.read_exact(&mut bytes).ok()?;
        if bytes[0] != 0xac || !matches!(bytes[1], 0x40 | 0x41) {
            return None;
        }
        let size = u16::from_be_bytes([bytes[2], bytes[3]]);
        let size = if size == 65535 {
            bytes.resize(7, 0);
            input.read_exact(&mut bytes[4..]).ok()?;
            u32::from_be_bytes([0, bytes[4], bytes[5], bytes[6]]) as usize
        } else {
            size as usize
        };
        let start = bytes.len();
        let n = start + size + 2 * usize::from(bytes[1] == 0x41);
        if n > 131072 || pos + n as u64 > len {
            return None;
        }
        bytes.resize(n, 0);
        input.read_exact(&mut bytes[start..]).ok()?;
        let (size, hz, samples) = info(&bytes)?;
        if idx.scale != 0 && idx.scale != hz {
            return None;
        }
        idx.scale = hz;
        idx.add(pos, size, samples, true)?;
        pos += n as u64;
    }
    Some((
        idx,
        2,
        Sound::Dolby(ac3::AudioDecoder::new(ac3::Codec::Ac4, 0)),
    ))
}
#[test]
fn ac4_stream() {
    use oxideav_core::{AudioFrame, CodecId, CodecParameters, Frame, SampleFormat};
    use std::io::Write;
    let mut p = CodecParameters::audio(CodecId::new("ac4"));
    p.channels = Some(2);
    p.sample_rate = Some(48000);
    p.sample_format = Some(SampleFormat::S16);
    let mut coder = oxideav_ac4::encoder::make_encoder(&p).unwrap();
    let mut data = vec![];
    for j in 0..12 {
        let mut samples = vec![];
        for i in 0..1920 {
            let t = ((j * 1920 + i) as f32) * std::f32::consts::TAU / 48000.;
            for hz in [440., 850.] {
                samples.extend_from_slice(&((12000. * (hz * t).sin()) as i16).to_le_bytes())
            }
        }
        coder
            .send_frame(&Frame::Audio(AudioFrame {
                pts: None,
                samples: 1920,
                data: vec![samples],
            }))
            .unwrap();
        while let Ok(frame) = coder.receive_packet() {
            data.extend_from_slice(&frame.data)
        }
    }
    coder.flush().unwrap();
    while let Ok(frame) = coder.receive_packet() {
        data.extend_from_slice(&frame.data)
    }
    let path = std::env::temp_dir().join(format!("wv-{}-stream.ac4", std::process::id()));
    let mut file = File::create_new(&path).unwrap();
    file.write_all(&data).unwrap();
    drop(file);
    let mut audio = lossless::FileAudio::open(&path, false).unwrap();
    let mut pcm = Vec::new();
    while let Some(block) = audio.output(100).unwrap() {
        pcm.extend_from_slice(block)
    }
    assert_eq!(pcm.len(), 12 * 1920 * 4);
    assert!(pcm.iter().filter(|v| **v != 0).count() > pcm.len() / 3);
    assert!(audio.seek(0.32));
    let end = audio.output(100).unwrap().unwrap();
    assert_eq!(end, &pcm[8 * 1920 * 4..9 * 1920 * 4]);
    drop(audio);
    std::fs::remove_file(path).unwrap();
}
