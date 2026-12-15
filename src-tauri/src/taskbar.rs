//! Windows taskbar artwork and a path-stable notification-area identity.
use super::{AppHandle, AppState, Manager, open_main, request_quit, show_all_fences, toggle_pause};
use sha2::{Digest, Sha256};
use std::io;
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::{GUID, w};

const CALLBACK: u32 = WM_APP + 17;
const KEY_SELECT: u32 = NIN_SELECT | 1;
const RETRY: usize = 1;

// Windows can keep using WM_SETICON handles after the call. Retain one per
// size for the life of the process, including when settings is re-created.
fn icon(size: i32) -> HICON {
    static CACHE: Mutex<Vec<(i32, usize)>> = Mutex::new(Vec::new());
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, handle)) = cache.iter().find(|(pixels, _)| *pixels == size) {
        return *handle as HICON;
    }
    // Tauri embeds the multi-size ICO under resource 32512 (IDI_APPLICATION).
    // LR_SHARED would let Windows return a handle cached at a different size.
    let handle = unsafe {
        LoadImageW(
            GetModuleHandleW(null()),
            IDI_APPLICATION,
            IMAGE_ICON,
            size,
            size,
            0,
        )
    };
    if !handle.is_null() {
        cache.push((size, handle as usize));
    }
    handle
}

pub(super) fn set_window_icons(hwnd: HWND) {
    // Windows 11 uses 24 logical pixels on the taskbar, 16 in small slots.
    // Use separate resources so neither has to upscale the first ICO frame.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        return;
    }
    for (kind, pixels) in [(ICON_SMALL, 16), (ICON_BIG, 24)] {
        let image = icon(((pixels * dpi + 48) / 96) as i32);
        if !image.is_null() {
            unsafe { SendMessageW(hwnd, WM_SETICON, kind as usize, image as LPARAM) };
        }
    }
}

// Explorer binds each GUID to the executable path. Include the path (but
// never the build, version or icon bytes) to keep dev and installed copies
// independent. This is a namespaced UUIDv8 made from a SHA-256 digest.
fn identity(path: &str) -> GUID {
    let digest = Sha256::new()
        .chain_update(b"io.github.hexbench/tray/main\0")
        .chain_update(path.to_lowercase())
        .finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    GUID::from_u128(u128::from_be_bytes(bytes))
}

struct Tray {
    app: AppHandle,
    hwnd: usize,
    guid: GUID,
    taskbar_created: u32,
}

// One hidden top-level window for this process. It survives recycling of
// every WebView and, unlike a message-only window, gets TaskbarCreated.
static TRAY: OnceLock<Tray> = OnceLock::new();

impl Tray {
    fn data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd as HWND,
            uFlags: NIF_GUID,
            guidItem: self.guid,
            ..Default::default()
        }
    }

    fn register(&self) -> io::Result<()> {
        let mut data = self.data();
        data.uFlags |= NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        data.uCallbackMessage = CALLBACK;
        data.hIcon = icon(unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()) });
        let mut tip = [0u16; 128];
        for (slot, unit) in tip.iter_mut().zip("HexBench".encode_utf16()) {
            *slot = unit;
        }
        data.szTip = tip;
        if data.hIcon.is_null() {
            return Err(io::Error::last_os_error());
        }
        // Explorer may send TaskbarCreated for a DPI change as well as a restart.
        unsafe {
            if Shell_NotifyIconW(NIM_ADD, &data) == 0 && Shell_NotifyIconW(NIM_MODIFY, &data) == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut version = self.data();
            version.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            if Shell_NotifyIconW(NIM_SETVERSION, &version) == 0 {
                let error = io::Error::last_os_error();
                Shell_NotifyIconW(NIM_DELETE, &self.data());
                return Err(error);
            }
        }
        log::info!("tray: registered with persistent Windows identity");
        Ok(())
    }

    fn menu(&self, x: i32, y: i32) {
        let hwnd = self.hwnd as HWND;
        let paused = self
            .app
            .state::<AppState>()
            .shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .paused;
        let checked = if paused { MF_CHECKED } else { MF_UNCHECKED };
        // Recreate the menu from live state so changes by hotkey are reflected.
        // No app locks may be held across TrackPopupMenu's nested message loop.
        let action = unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            AppendMenuW(menu, MF_STRING, 1, w!("打开主界面"));
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(menu, MF_STRING | checked, 2, w!("暂停边缘切换"));
            AppendMenuW(menu, MF_STRING, 3, w!("显示全部格子"));
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(menu, MF_STRING, 4, w!("退出"));
            SetForegroundWindow(hwnd);
            let action = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                x,
                y,
                0,
                hwnd,
                null(),
            );
            DestroyMenu(menu);
            PostMessageW(hwnd, WM_NULL, 0, 0);
            Shell_NotifyIconW(NIM_SETFOCUS, &self.data());
            action
        };
        match action {
            1 => open_main(&self.app),
            2 => toggle_pause(&self.app),
            3 => show_all_fences(&self.app),
            4 => request_quit(&self.app),
            _ => {}
        }
    }
}

unsafe extern "system" fn callback(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if let Some(tray) = TRAY.get() {
        if msg == CALLBACK {
            match lp as u32 & 0xffff {
                NIN_SELECT | KEY_SELECT => open_main(&tray.app),
                WM_CONTEXTMENU => tray.menu(wp as i16 as i32, (wp >> 16) as i16 as i32),
                _ => {}
            }
            return 0;
        }
        if msg == tray.taskbar_created || (msg == WM_TIMER && wp == RETRY) {
            unsafe { KillTimer(hwnd, RETRY) };
            if !super::QUITTING.load(std::sync::atomic::Ordering::SeqCst)
                && tray.register().is_err()
            {
                unsafe { SetTimer(hwnd, RETRY, 2000, None) };
            }
            return 0;
        }
    }
    unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
}

pub(super) fn install(app: &AppHandle) -> io::Result<()> {
    let path = std::env::current_exe()?;
    let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    if taskbar_created == 0 {
        return Err(io::Error::last_os_error());
    }
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("STATIC"),
            w!("HexBench Tray"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        )
    };
    if hwnd.is_null() {
        return Err(io::Error::last_os_error());
    }
    let tray = Tray {
        app: app.clone(),
        hwnd: hwnd as usize,
        guid: identity(&path.to_string_lossy()),
        taskbar_created,
    };
    if unsafe { SetWindowSubclass(hwnd, Some(callback), 1, 0) } == 0 {
        let error = io::Error::last_os_error();
        unsafe { DestroyWindow(hwnd) };
        return Err(error);
    }
    if let Err(error) = tray.register() {
        unsafe { DestroyWindow(hwnd) };
        return Err(error);
    }
    let _ = TRAY.set(tray);
    Ok(())
}

pub(super) fn remove() {
    if let Some(tray) = TRAY.get() {
        unsafe { Shell_NotifyIconW(NIM_DELETE, &tray.data()) };
    }
}
