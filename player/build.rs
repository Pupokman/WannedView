use std::env;
fn main() {
    if env::var("TARGET").unwrap() == "x86_64-pc-windows-gnu" {
        println!("cargo:rerun-if-env-changed=SDL_DIR");
        println!(
            "cargo:rustc-link-search=native={}/lib",
            env::var("SDL_DIR").unwrap()
        );
    } else {
        println!("cargo:rustc-link-arg=-lass");
    }
    println!("cargo:rustc-link-arg=-lSDL2");
}
