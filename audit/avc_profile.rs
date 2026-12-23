// Offline annex-B decoder profiling harness. No window or audio.
use rust_h264::{decoder::Decoder, nal::parse_annex_b, profile};
fn main() {
    let input = std::fs::read(std::env::args_os().nth(1).unwrap()).unwrap();
    let nals = parse_annex_b(&input);
    let mut decoder = Decoder::new();
    let mut count = 0usize;
    profile::set_enabled(true);
    for nal in nals {
        if decoder.decode_nal(&nal).unwrap().is_some() {
            count += 1;
        }
    }
    if decoder.flush().is_some() {
        count += 1;
    }
    assert_eq!(count, 360);
    for row in profile::snapshot() {
        println!("{} {} us", row.name, row.micros);
    }
}
