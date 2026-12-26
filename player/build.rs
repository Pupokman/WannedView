use std::env;
fn main() {
    let target = env::var("TARGET").unwrap();
    if target == "x86_64-pc-windows-msvc" {
        // The Windows player loads libass dynamically.
        println!("cargo:rerun-if-env-changed=SDL_DIR");
        if let Ok(dir) = env::var("SDL_DIR") {
            println!("cargo:rustc-link-search=native={dir}/lib");
        }
        println!("cargo:rustc-link-lib=SDL2");
        return;
    }
    if target == "x86_64-pc-windows-gnu" {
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
