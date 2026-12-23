use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
fn entries(p: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = fs::read_dir(p)?
        .map(|e| e.map(|v| v.path()))
        .collect::<io::Result<Vec<_>>>()?;
    files.sort();
    Ok(files)
}
fn uninstall(root: &Path, dir: &Path, out: &mut fs::File) -> io::Result<()> {
    for file in entries(dir)? {
        let name = file
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('/', "\\");
        if file.is_dir() {
            uninstall(root, &file, out)?;
            writeln!(out, "RMDir \"$INSTDIR\\{name}\"")?;
        } else {
            writeln!(out, "Delete \"$INSTDIR\\{name}\"")?
        }
    }
    Ok(())
}
fn main() -> io::Result<()> {
    let root = Path::new("bundle");
    for legacy in ["Media/wvav8.dll", "Media/libdav1d-7.dll"] {
        if root.join(legacy).exists() {
            return Err(io::Error::other(format!("stale media library {legacy}")));
        }
    }
    if env::args().any(|a| a == "--media") {
        let src = Path::new("player/target/x86_64-pc-windows-gnu/release");
        let dest = root.join("Media");
        fs::create_dir_all(dest.join("licenses"))?;
        for name in ["wvmedia.dll", "wannedmedia.exe"] {
            fs::copy(src.join(name), dest.join(name))?;
        }
        // Runtime and license files are pinned in the matching source distribution.
        for file in include_str!("runtime.txt").lines() {
            if !dest.join(file).is_file() {
                return Err(io::Error::other(format!("missing runtime {file}")));
            }
        }
        fs::copy("player/NOTICE.txt", dest.join("NOTICE.txt"))?;
    }
    for path in [
        "WannedView7.exe",
        "Media/wannedmedia.exe",
        "Media/wvmedia.dll",
        "Rust-Licenses.txt",
    ] {
        if !root.join(path).is_file() {
            panic!("missing {path}")
        }
    }
    uninstall(root, root, &mut fs::File::create("unfiles.nsh")?)
}
