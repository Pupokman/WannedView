// Run alone with SDL dummy drivers. The interactive
// player owns process-global SDL state, so use a separate test process.
use super::*;
#[test]
#[ignore = "isolated SDL event test"]
fn avc_controls() {
    use crate::ffi::{SDL_Event, SDL_PushEvent, SDLK_ESCAPE, SDLK_LEFT, SDLK_RIGHT, SDL_KEYDOWN};
    use std::time::Duration;
    let path = std::env::var_os("WV_CONTROL_CLIP").unwrap();

    let keys = std::thread::spawn(|| {
        for (ms, code) in [
            (500, b' ' as u32),
            (100, b't' as u32),
            (80, b'j' as u32),
            (80, b']' as u32),
            (150, b'.' as u32),
            (200, SDLK_RIGHT),
            (300, b'.' as u32),
            (250, SDLK_LEFT),
            (300, b' ' as u32),
            (350, b'm' as u32),
            (200, b'j' as u32),
            (250, b't' as u32),
            (80, b'j' as u32),
            (100, b'm' as u32),
            (100, SDLK_RIGHT),
            (250, SDLK_LEFT),
            (300, b' ' as u32),
            (300, SDLK_ESCAPE),
        ] {
            std::thread::sleep(Duration::from_millis(ms));
            unsafe {
                let mut event: SDL_Event = std::mem::zeroed();
                event.key.type_ = SDL_KEYDOWN;
                event.key.keysym.sym = code as _;
                assert_eq!(SDL_PushEvent(&mut event), 1);
            }
        }
    });
    let result = unsafe { play(Path::new(&path)) };
    keys.join().unwrap();
    unsafe { finish() }
    assert!(result.is_ok(), "{result:?}");
}
