fn main() {
    println!("cargo:rerun-if-changed=app.ico");
    println!("cargo:rerun-if-changed=app.rc");
    if std::env::var("TARGET").unwrap() == "x86_64-pc-windows-gnu" {
        let dst = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("app.o");
        let mut cmd = std::process::Command::new("x86_64-w64-mingw32-windres");
        if cfg!(unix) {
            cmd.arg("--preprocessor=x86_64-w64-mingw32-cpp-posix");
        }
        assert!(cmd
            .args(["-i", "app.rc", "-O", "coff", "-o"])
            .arg(&dst)
            .status()
            .unwrap()
            .success());
        println!("cargo:rustc-link-arg={}", dst.display());
    }
}
