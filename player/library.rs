include!("main.rs");
#[no_mangle]
pub extern "C" fn wv_play() {
    main()
}
