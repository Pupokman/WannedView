// Compare display planes by MP4 PTS. The demuxer for this independent
// decoder test is ffprobe. It does not rely on the player's timing parser.
use rust_h264::{
    decoder::Decoder,
    nal::{parse_annex_b, parse_avcc, NalUnitType::*},
};
use std::{env, fs};

fn main() {
    let dir = std::path::PathBuf::from(env::args_os().nth(1).unwrap());
    let mp4 = fs::read(dir.join("clip.mp4")).unwrap();
    let annex = fs::read(dir.join("video.264")).unwrap();
    let reference = fs::read(dir.join("video.yuv")).unwrap();
    let map = fs::read_to_string(dir.join("map.csv")).unwrap();
    let mut decoder = Decoder::new();
    for n in parse_annex_b(&annex) {
        match n.nal_unit_type {
            Sps | Pps => {
                decoder.decode_nal(&n).unwrap();
            }
            Slice | SliceIdr => break,
            _ => {}
        }
    }
    let mut frames = Vec::new();
    for record in map.lines() {
        let fields: Vec<usize> = record.split(',').map(|s| s.parse().unwrap()).collect();
        let [pts, size, offset] = fields[..] else {
            panic!("packet fields")
        };
        frames.push((pts, offset, size));
    }
    let mut timestamps: Vec<_> = frames.iter().map(|item| item.0).collect();
    timestamps.sort_unstable();
    timestamps.dedup();
    assert_eq!(timestamps.len(), frames.len());
    let expected = env::args()
        .nth(2)
        .map_or(36, |n| n.parse::<usize>().unwrap());
    assert!(expected > 0);
    assert_eq!(frames.len(), expected);
    for (pts, offset, size) in frames {
        for n in parse_avcc(&mp4[offset..offset + size], 4) {
            if matches!(n.nal_unit_type, Slice | SliceIdr) {
                assert!(decoder.decode_sample_nal(&n).unwrap().is_none());
            }
        }
        let frame = decoder.flush_display().unwrap();
        let (y, u, v) = frame.planes();
        let i = timestamps.binary_search(&pts).unwrap();
        let stride = y.len() + u.len() + v.len();
        assert_eq!(reference.len(), stride * timestamps.len());
        let mut off = i * stride;
        for (label, plane) in [("Y", y), ("U", u), ("V", v)] {
            let expected = &reference[off..off + plane.len()];
            assert!(plane == expected, "mismatch at frame {i} plane {label}");
            off += plane.len();
        }
    }
    println!("{expected} frames match");
}
