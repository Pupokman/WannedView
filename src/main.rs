#![cfg_attr(windows, windows_subsystem = "windows")]
mod media;
#[cfg(windows)]
mod desktop;
fn main() {
    if let Some(p) = std::env::args_os().nth(1) { if media::play(std::path::Path::new(&p)){return;} }
    #[cfg(windows)]
    desktop::run();
    #[cfg(not(windows))]
    for p in std::env::args_os().skip(1) {
        let path = std::path::PathBuf::from(p);
        let items = if wannedview::archive(&path) {
            wannedview::list(&path).unwrap()
        } else {
            vec![wannedview::Item::file(path)]
        };
        for i in items {
            match wannedview::read(&i) {
                Ok(v) => println!(
                    "{} {}x{} anim={}",
                    i.name(),
                    v.buf.width(),
                    v.buf.height(),
                    v.anim
                ),
                Err(e) => eprintln!("{} ERROR {e}", i.name()),
            }
        }
    }
}
