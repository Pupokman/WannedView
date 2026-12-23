fn main() {
    for name in ["vulkan","supported","video_toolbox","metal_interop"]{
        println!("cargo:rustc-check-cfg=cfg({name})");
    }
    if matches!(std::env::var("CARGO_CFG_TARGET_OS").as_deref(),Ok("linux"|"windows")){
        println!("cargo:rustc-cfg=vulkan");
        println!("cargo:rustc-cfg=supported");
    }
}
