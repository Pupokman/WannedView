use super::*;
use windows::{
    core::{Interface, Result as WinResult},
    Win32::{
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IServiceProvider,
                CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED,
            },
            Variant::VARIANT,
        },
        UI::Shell::{
            IFolderView, IShellBrowser, IShellItemArray, IShellWindows, SID_STopLevelBrowser,
            ShellWindows, _SVGIO, SIGDN_FILESYSPATH, SVGIO_ALLVIEW, SVGIO_FLAG_VIEWORDER,
        },
    },
};
unsafe fn shell_path(a: &IShellItemArray, i: u32) -> WinResult<PathBuf> {
    let name = a.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH)?;
    let path = PathBuf::from(OsString::from_wide(name.as_wide()));
    CoTaskMemFree(Some(name.0.cast()));
    Ok(path)
}
unsafe fn active_view(
    all: &IShellWindows,
    index: i32,
    dir: &std::path::Path,
) -> WinResult<Vec<PathBuf>> {
    let dispatch = all.Item(&VARIANT::from(index))?;
    let service: IServiceProvider = dispatch.cast()?;
    let browser: IShellBrowser = service.QueryService(&SID_STopLevelBrowser)?;
    let view = browser.QueryActiveShellView()?;
    let folder: IFolderView = view.cast()?;
    let a: IShellItemArray = folder.Items(_SVGIO(SVGIO_ALLVIEW.0 | SVGIO_FLAG_VIEWORDER.0))?;
    let n = a.GetCount()?;
    let mut files = Vec::new();
    for i in 0..n {
        let Ok(p) = shell_path(&a, i) else { continue };
        if !p.parent().is_some_and(|v| {
            v == dir
                || v.to_string_lossy()
                    .eq_ignore_ascii_case(&dir.to_string_lossy())
        }) {
            return Ok(vec![]);
        }
        files.push(p)
    }
    Ok(files)
}
unsafe fn query(dir: &std::path::Path) -> WinResult<Vec<PathBuf>> {
    let all: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
    for i in 0..all.Count()? {
        if let Ok(files) = active_view(&all, i, dir) {
            if !files.is_empty() {
                return Ok(files);
            }
        }
    }
    Ok(vec![])
}
pub(super) fn sort(items: &mut [Item]) -> bool {
    let Some(root) = items
        .first()
        .filter(|i| i.entry.is_none())
        .and_then(|i| i.path.parent())
        .map(std::path::Path::to_owned)
    else {
        return false;
    };
    static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    use std::sync::atomic::Ordering::SeqCst;
    if BUSY.swap(true, SeqCst) {
        return false;
    }
    let (tx, rx) = channel();
    thread::spawn(move || unsafe {
        if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() {
            let files = query(&root).unwrap_or_default();
            CoUninitialize();
            let _ = tx.send(files);
        }
        BUSY.store(false, SeqCst);
    });
    let Ok(v) = rx.recv_timeout(std::time::Duration::from_millis(1600)) else {
        return false;
    };
    let map: std::collections::HashMap<_, _> =
        v.into_iter().enumerate().map(|(n, p)| (p, n)).collect();
    if map.is_empty() {
        return false;
    }
    items.sort_by_key(|k| map.get(&k.path).copied().unwrap_or(usize::MAX));
    true
}
