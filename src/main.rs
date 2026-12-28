#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(windows)]
mod desktop;
mod media;
#[path = "../player/theme.rs"]
mod theme;
fn main() {
    #[cfg(windows)]
    if std::env::args_os()
        .nth(1)
        .is_some_and(|s| s == "--interface-colors")
    {
        desktop::colors::run();
        return;
    }
    if let Some(p) = std::env::args_os().nth(1) {
        if media::play_files(
            std::path::Path::new(&p),
            &std::env::args_os().skip(2).collect::<Vec<_>>(),
        ) {
            return;
        }
    }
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
