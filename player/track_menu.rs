//! One transient Windows menu for the current SDL window.
use crate::{
    audio_fx, preferences,
    session::{Positions, Queue, AUDIO, VIDEO},
};
use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};
use windows::{
    core::{w, PCWSTR, PWSTR},
    Win32::{
        Foundation::POINT,
        UI::{
            Controls::Dialogs::*, Input::KeyboardAndMouse::GetActiveWindow, WindowsAndMessaging::*,
        },
    },
};
pub const COLORS: usize = 401;
fn label(s: &str) -> Vec<u16> {
    s.chars()
        .filter(|c| !c.is_control())
        .take(110)
        .collect::<String>()
        .replace('&', "&&")
        .encode_utf16()
        .chain([0])
        .collect()
}
unsafe fn add(menu: HMENU, id: usize, text: &str, on: bool) {
    let flags = if id == 0 {
        MF_GRAYED
    } else if on {
        MF_CHECKED
    } else {
        MF_STRING
    };
    let _ = AppendMenuW(menu, flags, id, PCWSTR(label(text).as_ptr()));
}
unsafe fn group(parent: HMENU, text: &str) -> Option<HMENU> {
    let child = CreatePopupMenu().ok()?;
    if AppendMenuW(
        parent,
        MF_POPUP,
        child.0 as usize,
        PCWSTR(label(text).as_ptr()),
    )
    .is_err()
    {
        let _ = DestroyMenu(child);
        return None;
    }
    Some(child)
}
unsafe fn separator(menu: HMENU) {
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, w!(""));
}
fn tr(ru: &'static str, en: &'static str, english: bool) -> &'static str {
    if english {
        en
    } else {
        ru
    }
}
fn open_filters(en: bool) -> Vec<u16> {
    let masks = |types: &str| {
        types
            .split_ascii_whitespace()
            .map(|ext| format!("*.{ext}"))
            .collect::<Vec<_>>()
            .join(";")
    };
    let video = masks(VIDEO);
    let audio = masks(AUDIO);
    let lists = "*.m3u;*.m3u8";
    let subtitles = "*.srt;*.vtt;*.ass;*.ssa";
    let all = format!("{video};{audio};{lists};{subtitles}");
    let mut filters = Vec::new();
    for (title, mask) in [
        (
            tr("Все поддерживаемые файлы", "All supported files", en),
            all.as_str(),
        ),
        (tr("Видео", "Video", en), video.as_str()),
        (tr("Аудио", "Audio", en), audio.as_str()),
        (tr("Плейлисты", "Playlists", en), lists),
        (tr("Субтитры", "Subtitles", en), subtitles),
        (tr("Все файлы", "All files", en), "*.*"),
    ] {
        filters.extend(title.encode_utf16().chain([0]));
        filters.extend(mask.encode_utf16().chain([0]));
    }
    filters.push(0);
    filters
}

// Explorer returns either one absolute path or a directory followed by names.
fn selected_files(buffer: &[u16]) -> Vec<PathBuf> {
    let mut parts = buffer
        .split(|&unit| unit == 0)
        .take_while(|part| !part.is_empty())
        .map(OsString::from_wide)
        .peekable();
    let Some(first) = parts.next() else {
        return Vec::new();
    };
    let path = PathBuf::from(first);
    if parts.peek().is_none() {
        vec![path]
    } else {
        parts.map(|file| path.join(file)).collect()
    }
}

pub fn choose_files() -> Vec<PathBuf> {
    // SDL dispatches menu actions and Ctrl+O on the player window's UI thread.
    let owner = unsafe { GetActiveWindow() };
    if owner.0.is_null() {
        return Vec::new();
    }
    let en = crate::theme::english();
    let filters = open_filters(en);
    let mut buffer = vec![0u16; 512 * 1024];
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrTitle: if en {
            w!("Open files")
        } else {
            w!("Открыть файлы")
        },
        lpstrFilter: PCWSTR(filters.as_ptr()),
        nFilterIndex: 1,
        lpstrFile: PWSTR(buffer.as_mut_ptr()),
        nMaxFile: buffer.len() as u32,
        Flags: OFN_EXPLORER
            | OFN_ALLOWMULTISELECT
            | OFN_NOCHANGEDIR
            | OFN_HIDEREADONLY
            | OFN_ENABLESIZING
            | OFN_PATHMUSTEXIST
            | OFN_FILEMUSTEXIST,
        ..Default::default()
    };
    if unsafe { GetOpenFileNameW(&mut dialog) }.as_bool() {
        selected_files(&buffer)
    } else {
        Vec::new()
    }
}

fn playlist_destination(path: &std::path::Path) -> bool {
    use std::path::{Component, Prefix};
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        && path.is_absolute()
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("m3u8"))
        && path
            .file_name()
            .is_some_and(|name| !name.as_encoded_bytes().contains(&b':'))
}

pub fn save_playlist_as() -> Option<PathBuf> {
    let owner = unsafe { GetActiveWindow() };
    if owner.0.is_null() {
        return None;
    }
    let en = crate::theme::english();
    let mut buffer = vec![0u16; 32768];
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrTitle: if en {
            w!("Save playlist")
        } else {
            w!("Сохранить список")
        },
        lpstrFilter: if en {
            w!("Playlist (*.m3u8)\0*.m3u8\0")
        } else {
            w!("Плейлист (*.m3u8)\0*.m3u8\0")
        },
        nFilterIndex: 1,
        lpstrDefExt: w!("m3u8"),
        lpstrFile: PWSTR(buffer.as_mut_ptr()),
        nMaxFile: buffer.len() as u32,
        Flags: OFN_EXPLORER
            | OFN_NOCHANGEDIR
            | OFN_HIDEREADONLY
            | OFN_NOREADONLYRETURN
            | OFN_ENABLESIZING
            | OFN_PATHMUSTEXIST
            | OFN_OVERWRITEPROMPT,
        ..Default::default()
    };
    while unsafe { GetSaveFileNameW(&mut dialog) }.as_bool() {
        let end = buffer.iter().position(|&c| c == 0)?;
        let path = PathBuf::from(OsString::from_wide(&buffer[..end]));
        // Never change a filename after Explorer checked it for overwrites.
        if playlist_destination(&path) {
            return Some(path);
        }
        let warning = if en {
            w!("Choose a local file with the .m3u8 extension.")
        } else {
            w!("Выберите локальный файл с расширением .m3u8.")
        };
        unsafe {
            let _ = MessageBoxW(
                Some(owner),
                warning,
                dialog.lpstrTitle,
                MB_ICONWARNING | MB_OK,
            );
        }
    }
    None
}

pub unsafe fn show(
    audio: &[String],
    active: usize,
    subs: &[(String, std::ffi::CString)],
    selected: usize,
    offset: i32,
    section: char,
    video: bool,
    queue: &Queue,
    positions: &Positions,
    has_sound: bool,
) -> usize {
    let mut point = POINT::default();
    if GetCursorPos(&mut point).is_err() {
        return 0;
    }
    let hwnd = GetForegroundWindow();
    let mut pid = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid != std::process::id() {
        return 0;
    }
    let Ok(menu) = CreatePopupMenu() else {
        return 0;
    };
    let en = crate::theme::english();
    let t = |ru, us| tr(ru, us, en);
    let root = section == 'p';
    if root {
        add(
            menu,
            419,
            t("Открыть файлы…    Ctrl+O", "Open files…    Ctrl+O"),
            false,
        );
        if let Some(q) = group(
            menu,
            &format!(
                "{}    {} / {}",
                t("Очередь", "Queue"),
                queue.at + 1,
                queue.files.len()
            ),
        ) {
            add(
                q,
                if queue.at > 0 { 410 } else { 0 },
                t("Предыдущий файл    PgUp", "Previous file    PgUp"),
                false,
            );
            add(
                q,
                if queue.at + 1 < queue.files.len() {
                    411
                } else {
                    0
                },
                t("Следующий файл    PgDn", "Next file    PgDn"),
                false,
            );
            add(
                q,
                412,
                t(
                    "Играть дальше по списку    N",
                    "Play next automatically    N",
                ),
                queue.auto,
            );
            add(
                q,
                413,
                t("Повторять файл    L", "Repeat current file    L"),
                queue.repeat,
            );
            add(
                q,
                420,
                t("Сохранить список…    Ctrl+S", "Save playlist…    Ctrl+S"),
                false,
            );
            separator(q);
            let first = queue
                .at
                .saturating_sub(10)
                .min(queue.files.len().saturating_sub(21));
            for (i, p) in queue.files.iter().enumerate().skip(first).take(21) {
                let name = p.file_name().unwrap_or_default().to_string_lossy();
                add(q, 1000 + i, &format!("{}. {name}", i + 1), i == queue.at);
            }
        }
        if let Some(m) = group(menu, t("Закладки", "Bookmarks")) {
            add(
                m,
                414,
                t(
                    "Добавить или убрать здесь    I",
                    "Toggle at current time    I",
                ),
                false,
            );
            add(m, 415, t("Предыдущая    ,", "Previous    ,"), false);
            add(m, 416, t("Следующая    /", "Next    /"), false);
            add(m, 417, t("В начало    Home", "Restart    Home"), false);
            if !positions.marks.is_empty() {
                separator(m);
            }
            for (i, &ms) in positions.marks.iter().enumerate() {
                add(
                    m,
                    800 + i,
                    &format!("{}.{:03}", crate::stamp(ms as f64 / 1000.), ms % 1000),
                    false,
                )
            }
        }
        if has_sound {
            if let Some(m) = group(menu, t("Эквалайзер    X", "Equalizer    X")) {
                for (i, &p) in preferences::PROFILES.iter().enumerate() {
                    add(
                        m,
                        500 + i,
                        preferences::name(p, en),
                        audio_fx::preset() == p,
                    )
                }
                separator(m);
                for (i, (&freq, gain)) in audio_fx::HZ.iter().zip(audio_fx::bands()).enumerate() {
                    if let Some(b) = group(
                        m,
                        &format!("{freq} {}    {gain:+} {}", t("Гц", "Hz"), t("дБ", "dB")),
                    ) {
                        for step in (0..19usize).rev() {
                            let db = step as i8 - 9;
                            add(
                                b,
                                600 + 19 * i + step,
                                &format!("{db:+} {}", t("дБ", "dB")),
                                db == gain,
                            );
                        }
                    }
                }
                add(m, 505, t("Обнулить полосы", "Reset bands"), false);
            }
        }
    }
    if video && section != 'J' {
        let name = t("Аудиодорожки    T", "Audio tracks    T");
        if let Some(m) = if root { group(menu, name) } else { Some(menu) } {
            if audio.is_empty() {
                add(
                    m,
                    0,
                    t("Нет поддерживаемых дорожек", "No supported tracks"),
                    false,
                );
            }
            for (i, name) in audio.iter().enumerate() {
                add(m, 100 + i, &format!("{}. {name}", i + 1), i == active);
            }
        }
    }
    if video && section != 'T' {
        let name = t("Субтитры    J", "Subtitles    J");
        if let Some(m) = if root { group(menu, name) } else { Some(menu) } {
            add(m, 200, t("Выключены", "Off"), selected == 0);
            for (i, (name, _)) in subs.iter().enumerate().take(99) {
                add(m, 201 + i, &format!("{}. {name}", i + 1), selected == i + 1);
            }
            if !subs.is_empty() {
                separator(m);
                add(
                    m,
                    301,
                    t("На 100 мс раньше    [", "100 ms earlier    ["),
                    false,
                );
                add(
                    m,
                    302,
                    t("На 100 мс позже    ]", "100 ms later    ]"),
                    false,
                );
                add(
                    m,
                    303,
                    &format!(
                        "{} ({offset:+} {})    K",
                        t("Сбросить сдвиг", "Reset offset"),
                        t("мс", "ms")
                    ),
                    false,
                );
            }
            add(
                m,
                0,
                t(
                    "Перетащите SRT, VTT, ASS или SSA в окно",
                    "Drop SRT, VTT, ASS or SSA into the window",
                ),
                false,
            );
        }
    }
    if root {
        separator(menu);
        add(
            menu,
            418,
            t("Поверх окон    F11", "Always on top    F11"),
            queue.on_top,
        );
        add(
            menu,
            COLORS,
            t("Цвета интерфейса    F12", "Interface colors    F12"),
            false,
        );
    }
    let command = TrackPopupMenu(
        menu,
        TPM_RETURNCMD
            | TPM_NONOTIFY
            | TPM_RIGHTBUTTON
            | if root {
                TPM_LEFTALIGN
            } else {
                TPM_BOTTOMALIGN | TPM_RIGHTALIGN
            },
        point.x,
        point.y,
        None,
        hwnd,
        None,
    )
    .0;
    let _ = DestroyMenu(menu);
    command as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_dialog_only_returns_local_playlists() {
        let valid = |p: &str| playlist_destination(std::path::Path::new(p));
        assert!(valid(r"D:\Кино\Мой список.M3U8"));
        assert!(!valid(r"D:\Кино\movie.mkv"));
        assert!(!valid(r"D:\Кино\movie.mkv:list.m3u8"));
        assert!(!valid(r"\\server\share\list.m3u8"));
        assert!(!valid("list.m3u8"));
    }

    #[test]
    fn explorer_keeps_unicode_and_selection_order() {
        let parse = |s: &str| selected_files(&s.encode_utf16().collect::<Vec<_>>());
        assert!(parse("\0\0").is_empty());
        assert_eq!(
            parse("C:\\Кино\\Кадр 2.mkv\0\0"),
            [PathBuf::from(r"C:\Кино\Кадр 2.mkv")]
        );
        assert_eq!(
            parse("C:\\Кино\0Кадр 2.mkv\0Кадр 2.srt\0\0"),
            [
                PathBuf::from(r"C:\Кино\Кадр 2.mkv"),
                PathBuf::from(r"C:\Кино\Кадр 2.srt")
            ]
        );
    }

    #[test]
    fn both_locales_offer_all_supported_file_types() {
        for en in [false, true] {
            let filters = String::from_utf16(&open_filters(en)).unwrap();
            assert!(filters.ends_with("*.*\0\0"));
            let all = filters.split('\0').nth(1).unwrap();
            for mask in [
                "*.au", "*.snd", "*.m3u", "*.m3u8", "*.mkv", "*.srt", "*.vtt", "*.ass", "*.ssa",
            ] {
                assert!(all.split(';').any(|item| item == mask));
            }
        }
    }
}
