use std::path::Path;
pub const TYPES: &str =
    "webm mkv ivf opus mp4 m4v mov avi mp1 mp2 mp3 wav flac m4a m4b aac ogg oga aiff aif alac mka caf qt 3gp 3g2 ac3 eac3 ec3 ac4 dts truehd thd wv tta au snd m3u m3u8";
pub fn play(file: &Path) -> bool {
    play_files(file, &[])
}
pub fn play_files(file: &Path, rest: &[std::ffi::OsString]) -> bool {
    if !file
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| TYPES.split_whitespace().any(|t| t.eq_ignore_ascii_case(e)))
        || !file.is_file()
    {
        return false;
    }
    let result = std::env::current_exe().and_then(|p| {
        let player = p
            .with_file_name("Media")
            .join(format!("wannedmedia{}", std::env::consts::EXE_SUFFIX));
        std::process::Command::new(player)
            .arg(std::path::absolute(file)?)
            .args(
                rest.iter()
                    .filter(|arg| Path::new(arg).is_file())
                    .map(std::path::absolute)
                    .collect::<Result<Vec<_>, _>>()?,
            )
            .spawn()
    });
    match result {
        Ok(mut child) => {
            #[cfg(not(windows))]
            let _ = child.wait();
            #[cfg(windows)]
            let _ = &mut child;
        }
        Err(e) => {
            let msg = format!("Wanned View Media: {e}");
            #[cfg(windows)]
            unsafe {
                use windows_sys::Win32::UI::WindowsAndMessaging::*;
                MessageBoxW(
                    std::ptr::null_mut(),
                    msg.encode_utf16().chain([0]).collect::<Vec<_>>().as_ptr(),
                    std::ptr::null(),
                    MB_ICONERROR,
                );
            }
            #[cfg(not(windows))]
            eprintln!("{msg}");
        }
    }
    true
}
