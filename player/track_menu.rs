// Invoked on the SDL window thread. No permanent menu bar.
use windows::{
    core::{w, PCWSTR},
    Win32::{Foundation::POINT, UI::WindowsAndMessaging::*},
};
pub unsafe fn show(
    audio: &[String],
    active: usize,
    subs: &[(String, std::ffi::CString)],
    selected: usize,
    offset: i32,
    section: char,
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
    let add = |id: usize, name: &str, checked: bool| {
        let flags = if id == 0 {
            MF_GRAYED
        } else if checked {
            MF_CHECKED
        } else {
            MF_STRING
        };
        let v: Vec<u16> = name
            .chars()
            .filter(|c| !c.is_control())
            .take(110)
            .collect::<String>()
            .replace('&', "&&")
            .encode_utf16()
            .chain([0])
            .collect();
        let _ = AppendMenuW(menu, flags, id, PCWSTR(v.as_ptr()));
    };
    if section != 'J' {
        add(0, "Аудиодорожки    T", false);
        if audio.is_empty() {
            add(0, "Нет поддерживаемых дорожек", false);
        }
        for (i, name) in audio.iter().enumerate() {
            add(100 + i, &format!("{}. {}", i + 1, name), i == active)
        }
    }
    if section == 'p' {
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, w!(""));
    }
    if section != 'T' {
        add(0, "Субтитры    J", false);
        add(200, "Выключены", selected == 0);
        for (i, (name, _)) in subs.iter().enumerate() {
            add(201 + i, &format!("{}. {}", i + 1, name), selected == i + 1)
        }
        if !subs.is_empty() {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, w!(""));
            add(301, "На 100 мс раньше    [", false);
            add(302, "На 100 мс позже    ]", false);
            add(303, &format!("Сбросить сдвиг ({offset:+} мс)    K"), false);
        }
        if subs.is_empty() {
            add(0, "Нет доступных субтитров", false);
        }
    }
    let command = TrackPopupMenu(
        menu,
        TPM_RETURNCMD
            | TPM_NONOTIFY
            | TPM_RIGHTBUTTON
            | if section == 'p' {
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
