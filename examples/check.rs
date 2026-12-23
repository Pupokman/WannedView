use wannedview::*;
fn main() -> Res<()> {
    let dir = std::env::temp_dir().join("wvp62-check");
    std::fs::create_dir_all(&dir)?;
    for n in [96, 120, 144, 192] {
        logo(n).save(dir.join(format!("logo{n}.png")))?;
    }
    std::fs::write(dir.join("page.pdf"), pdf(&logo(192))?)?;
    for p in std::env::args_os().skip(1) {
        let path = std::path::PathBuf::from(p);
        let k = if archive(&path) {
            list(&path)?.remove(0)
        } else {
            Item::file(path)
        };
        let bytes = movie(&k)?;
        println!("{}  {}", k.name(), bytes.len());
        std::fs::write(dir.join(format!("{}.mp4", k.name())), bytes)?;
    }
    Ok(())
}
