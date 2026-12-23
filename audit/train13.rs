use rust_h264::{decoder::Decoder, nal::parse_annex_b};
// Offline annex-B decoder profiling harness. No window or audio.
fn main() {
    let input = std::fs::read(std::env::args_os().nth(1).unwrap()).unwrap();
    let nals = parse_annex_b(&input);
    let mut decoder = Decoder::new();
    let mut count = 0usize;
    for nal in nals {
        if decoder.decode_nal(&nal).unwrap().is_some() {
            count += 1;
        }
    }
    if decoder.flush().is_some() {
        count += 1;
    }
    println!("Decoded {count}");
}
