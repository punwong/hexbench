//! Thin Win32 layer, backed by the official `windows-sys` raw bindings.
//!
//! The core crate deliberately stays close to the metal: it only needs
//! `EnumDisplayMonitors`, `GetMonitorInfoW`, `MonitorFromPoint` and
//! `GetCursorPos`, and `windows-sys` gives us those with no runtime cost and no
//! hand-maintained struct layouts.

use std::ffi::OsString;
use std::ffi::c_void;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::GlobalFree;
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT, TRUE};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL,
    MONITORINFO, MONITORINFOEXW, MonitorFromPoint, ScreenToClient,
};
use windows_sys::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::System::Ole::{DoDragDrop, OleInitialize};
use windows_sys::Win32::System::StationsAndDesktops::{CloseDesktop, DESKTOP_READOBJECTS, OpenInputDesktop};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, SendInput, VK_CONTROL, VK_D, VK_LBUTTON, VK_LEFT, VK_LWIN, VK_MBUTTON, VK_MENU,
    VK_RBUTTON, VK_RETURN, VK_RIGHT, VK_TAB, VK_V,
};
use windows_sys::Win32::UI::Shell::Common::ITEMIDLIST;
use windows_sys::Win32::UI::Shell::{
    CMINVOKECOMMANDINFO, SHBindToParent, SHCreateDataObject, SHGetIDListFromObject, SHGetKnownFolderPath,
    SHParseDisplayName,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DeleteMenu, DestroyMenu, DestroyWindow,
    EnumChildWindows, EnumWindows, GA_ROOT, GWL_EXSTYLE, GWLP_USERDATA, GetAncestor, GetClassNameW,
    GetCursorPos, GetDlgCtrlID, GetDlgItem, GetForegroundWindow, GetMenuItemCount, GetMenuStringW, GetParent,
    GetSubMenu, GetWindowLongPtrW, GetWindowLongW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, HMENU, InsertMenuW, IsWindowVisible, MF_BYPOSITION, MF_GRAYED, MF_POPUP,
    MF_SEPARATOR, MF_STRING, RegisterClassW, SWP_ASYNCWINDOWPOS, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetCursorPos, SetWindowLongPtrW, SetWindowLongW, SetWindowPos,
    TrackPopupMenuEx, WM_DRAWITEM, WM_INITMENUPOPUP, WM_MEASUREITEM, WM_MENUCHAR, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP, WindowFromPoint,
};
use windows_sys::core::BOOL;
use windows_sys::core::GUID;

use crate::geometry::EdgeProbe;
use crate::model::{Monitor, Rect};
use crate::trigger::Direction;

/// `MONITORINFOF_PRIMARY` is not re-exported by `windows-sys` 0.61.
const MONITORINFOF_PRIMARY: u32 = 0x1;
/// `SWP_NOOWNERZORDER` is not re-exported by `windows-sys` 0.61 either.
const SWP_NOOWNERZORDER: u32 = 0x0200;

/// Current cursor position in physical pixels, or `None` if the call failed.
pub fn cursor_pos() -> Option<(i32, i32)> {
    let mut point = POINT { x: 0, y: 0 };
    // SAFETY: the pointer is valid for the duration of the call.
    let ok = unsafe { GetCursorPos(&mut point) };
    (ok != 0).then_some((point.x, point.y))
}

/// `true` when the given point lies on any monitor.
///
/// This is exactly `MonitorFromPoint(..., MONITOR_DEFAULTTONULL)`, which is what
/// makes the segmentation match the real desktop.
pub fn point_on_monitor(x: i32, y: i32) -> bool {
    // SAFETY: plain value in, handle out.
    let handle = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONULL) };
    !handle.is_null()
}

// ---------------------------------------------------------------------------
// 虚拟桌面：把窗口搬到当前桌面
// ---------------------------------------------------------------------------

/// `IVirtualDesktopManager` —— Windows SDK 里的公开接口，只对**本进程**的窗口
/// 生效。资源管理器「在所有桌面上显示」用的那个未公开接口在 Windows 11 24H2
/// 上已经被移除（CLSID 不再注册），所以这里改用公开的「搬窗口」。
#[repr(C)]
struct DesktopManagerVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    is_window_on_current_desktop: unsafe extern "system" fn(*mut c_void, HWND, *mut i32) -> i32,
    get_window_desktop_id: unsafe extern "system" fn(*mut c_void, HWND, *mut GUID) -> i32,
    move_window_to_desktop: unsafe extern "system" fn(*mut c_void, HWND, *const GUID) -> i32,
}

const CLSID_VIRTUAL_DESKTOP_MANAGER: GUID = GUID::from_u128(0xAA50_9086_5CA9_4C25_8F95_589D_3C07_B48A);
const IID_IVIRTUAL_DESKTOP_MANAGER: GUID = GUID::from_u128(0xA5CD_92FF_29BE_454C_8D04_D828_79FB_3F1B);

fn desktop_manager() -> Result<*mut c_void, String> {
    // SAFETY: standard COM activation on the calling thread.
    unsafe {
        let _ = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let mut object: *mut c_void = std::ptr::null_mut();
        let hr = CoCreateInstance(
            &CLSID_VIRTUAL_DESKTOP_MANAGER,
            std::ptr::null_mut(),
            CLSCTX_ALL,
            &IID_IVIRTUAL_DESKTOP_MANAGER,
            &mut object,
        );
        if hr < 0 || object.is_null() {
            return Err(format!("CoCreateInstance 0x{hr:08x}"));
        }
        Ok(object)
    }
}

/// Registry layout (little-endian fields) → GUID.
fn guid_from_desktop_id(bytes: &[u8; 16]) -> GUID {
    GUID {
        data1: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        data2: u16::from_le_bytes([bytes[4], bytes[5]]),
        data3: u16::from_le_bytes([bytes[6], bytes[7]]),
        data4: [
            bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
        ],
    }
}

/// 窗口是否在当前（用户正看着的）虚拟桌面上。`None` 表示查不到。
pub fn window_on_current_desktop(hwnd: isize) -> Option<bool> {
    if hwnd == 0 {
        return None;
    }
    let object = desktop_manager().ok()?;
    let mut on_current: i32 = 0;
    // SAFETY: `object` 是刚激活的接口；只调用 IsWindowOnCurrentVirtualDesktop。
    unsafe {
        let vtable = *(object as *mut *const DesktopManagerVtbl);
        let hr = ((*vtable).is_window_on_current_desktop)(object, hwnd as HWND, &mut on_current);
        ((*vtable).release)(object);
        (hr >= 0).then_some(on_current != 0)
    }
}

/// 把窗口搬到当前虚拟桌面。
///
/// 从别的桌面呼出窗口时，`ShowWindow` 只会让它在**原来的桌面**上可见，
/// 眼前的桌面不会跟着切过去——看起来就是「点了没反应」。
pub fn move_window_to_current_desktop(hwnd: isize) -> Result<(), String> {
    let desktop = current_desktop_id().ok_or_else(|| "读不到当前桌面".to_string())?;
    let bytes: [u8; 16] = desktop
        .as_slice()
        .try_into()
        .map_err(|_| "当前桌面的 id 长度不对".to_string())?;
    move_window_to_desktop(hwnd, &bytes)
}

/// Move one of our windows to the desktop identified by the registry id.
pub fn move_window_to_desktop(hwnd: isize, desktop: &[u8; 16]) -> Result<(), String> {
    if hwnd == 0 {
        return Err("no window handle".to_string());
    }
    let target = guid_from_desktop_id(desktop);
    let object = desktop_manager()?;
    // SAFETY: `object` is the interface just activated; only MoveWindowToDesktop
    // is called, and it is documented to accept our own windows.
    unsafe {
        let vtable = *(object as *mut *const DesktopManagerVtbl);
        let hr = ((*vtable).move_window_to_desktop)(object, hwnd as HWND, &target);
        ((*vtable).release)(object);
        if hr < 0 {
            return Err(format!("MoveWindowToDesktop 0x{hr:08x}"));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 从窗口里把文件拖出去（OLE 拖拽源）
// ---------------------------------------------------------------------------
// 从窗口里把文件拖出去（OLE 拖拽源 + Shell 数据对象）
// ---------------------------------------------------------------------------

const DRAGDROP_S_DROP: i32 = 0x0004_0100u32 as i32;
const DRAGDROP_S_CANCEL: i32 = 0x0004_0101u32 as i32;
const DRAGDROP_S_USEDEFAULTCURSORS: i32 = 0x0004_0102u32 as i32;

const S_OK: i32 = 0;

const CF_HDROP: u16 = 15;
const CF_UNICODETEXT: u16 = 13;
const DROPEFFECT_COPY_VAL: u32 = 1;
const DROPEFFECT_MOVE_VAL: u32 = 2;

/// 鼠标左键是否按着（`MK_LBUTTON`）。
const MK_LBUTTON: u32 = 0x0001;

// ---------------------------------------------------------------------------
// IDropSource
// ---------------------------------------------------------------------------

#[repr(C)]
struct DropSourceVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    query_continue_drag: unsafe extern "system" fn(*mut c_void, i32, u32) -> i32,
    give_feedback: unsafe extern "system" fn(*mut c_void, u32) -> i32,
}

#[repr(C)]
struct DropSource {
    vtbl: *const DropSourceVtbl,
    refs: u32,
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe extern "system" fn ds_query_interface(
    this: *mut c_void,
    _iid: *const GUID,
    out: *mut *mut c_void,
) -> i32 {
    if !out.is_null() {
        *out = this;
        ds_add_ref(this);
    }
    S_OK
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe extern "system" fn ds_add_ref(this: *mut c_void) -> u32 {
    let source = &mut *(this as *mut DropSource);
    source.refs += 1;
    source.refs
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe extern "system" fn ds_release(this: *mut c_void) -> u32 {
    let source = &mut *(this as *mut DropSource);
    source.refs = source.refs.saturating_sub(1);
    if source.refs == 0 {
        drop(Box::from_raw(this as *mut DropSource));
        return 0;
    }
    source.refs
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe extern "system" fn ds_query_continue_drag(
    _this: *mut c_void,
    escape_pressed: i32,
    key_state: u32,
) -> i32 {
    if escape_pressed != 0 {
        return DRAGDROP_S_CANCEL;
    }
    if key_state & MK_LBUTTON == 0 {
        // 松手时停在「打开 / 保存 / 选择文件夹」对话框上：这次拖放不给它处理。
        // Windows 的对话框收到文件拖放要么什么都不做，要么把拖放循环卡在那里
        // （对方线程在 Drop 里等我们，我们等它返回）。直接取消，交给
        // `navigate_file_dialog` 把对话框跳到目标文件夹。
        let (x, y) = cursor_position();
        if file_dialog_at_quiet(x, y).is_some() {
            return DRAGDROP_S_CANCEL;
        }
        return DRAGDROP_S_DROP;
    }
    S_OK
}

#[allow(unsafe_op_in_unsafe_fn)]
unsafe extern "system" fn ds_give_feedback(_this: *mut c_void, _effect: u32) -> i32 {
    DRAGDROP_S_USEDEFAULTCURSORS
}

static DROP_SOURCE_VTBL: DropSourceVtbl = DropSourceVtbl {
    query_interface: ds_query_interface,
    add_ref: ds_add_ref,
    release: ds_release,
    query_continue_drag: ds_query_continue_drag,
    give_feedback: ds_give_feedback,
};

/// 把一组宽字符路径包成 `DROPFILES`（fWide = 1，双 `\0` 结尾）放进 HGLOBAL。
fn hdrop_for(files: &[u16]) -> *mut c_void {
    // DROPFILES: pFiles(4) + pt(8) + fNC(4) + fWide(4) = 20 字节
    const HEADER: usize = 20;
    let bytes = HEADER + std::mem::size_of_val(files);
    // SAFETY: 标准的内存分配/拷贝，失败时返回空指针由调用方处理。
    unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if handle.is_null() {
            return std::ptr::null_mut();
        }
        let base = GlobalLock(handle);
        if base.is_null() {
            GlobalFree(handle);
            return std::ptr::null_mut();
        }
        std::ptr::write_bytes(base as *mut u8, 0, bytes);
        (*(base as *mut u32)) = HEADER as u32; // pFiles
        (*(base.add(16) as *mut i32)) = 1; // fWide
        let names = base.add(HEADER) as *mut u16;
        std::ptr::copy_nonoverlapping(files.as_ptr(), names, files.len());
        GlobalUnlock(handle);
        handle
    }
}
/// 把若干文件放进剪贴板（`CF_HDROP`），资源管理器里 `Ctrl+V` 即可粘贴。
pub fn copy_files_to_clipboard(paths: &[std::path::PathBuf]) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    if paths.is_empty() {
        return Err("no files".to_string());
    }
    let mut files: Vec<u16> = Vec::new();
    for path in paths {
        files.extend(path.as_os_str().encode_wide());
        files.push(0);
    }
    files.push(0);
    // SAFETY: standard clipboard exchange; every handle is checked.
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return Err("OpenClipboard failed".to_string());
        }
        let _ = EmptyClipboard();
        let handle = hdrop_for(&files);
        if handle.is_null() {
            let _ = CloseClipboard();
            return Err("out of memory".to_string());
        }
        if SetClipboardData(CF_HDROP as u32, handle).is_null() {
            GlobalFree(handle);
            let _ = CloseClipboard();
            return Err("SetClipboardData failed".to_string());
        }
        let _ = CloseClipboard();
    }
    Ok(())
}

/// 把窗口裁成 `width × height` 的圆角区域：Windows 对窗口有最小宽度限制，
/// 胶囊只能开成 136 宽，用窗口区域把它裁成一个 44 的小圆钮，空白部分连
/// 鼠标点击都不会命中。
pub fn set_window_round_region(hwnd: isize, width: i32, height: i32) -> bool {
    use windows_sys::Win32::Graphics::Gdi::SetWindowRgn;
    use windows_sys::Win32::Graphics::Gdi::{CreateRoundRectRgn, DeleteObject};
    // SAFETY: 区域句柄交给系统后由系统释放（SetWindowRgn 成功即接管）。
    unsafe {
        // 圆角矩形：页面把窗口区域填满，圆角由区域裁出来——WebView2 会在
        // 区域里补一层默认底色，只有让页面画满区域才看不到那块灰。
        // 半径取高度的 22%（44 高就是 10），1 位区域的锯齿在这个半径下不明显。
        // 半径取高度的一半 = 胶囊形（扁宽圆角矩形）。
        let radius = (height / 2).max(2);
        let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, radius, radius);
        if region.is_null() {
            return false;
        }
        if SetWindowRgn(hwnd as _, region, 1) == 0 {
            let _ = DeleteObject(region);
            return false;
        }
        true
    }
}

/// 把纯文本放进剪贴板（便签的「复制」按钮用）。
pub fn set_clipboard_text(text: &str) -> Result<(), String> {
    if text.is_empty() {
        return Err("没有可复制的文字".to_string());
    }
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * 2;
    // SAFETY: 标准剪贴板交换；每个句柄都检查过。
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return Err("剪贴板被别的程序占着，稍后再试".to_string());
        }
        let _ = EmptyClipboard();
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if handle.is_null() {
            let _ = CloseClipboard();
            return Err("内存不足".to_string());
        }
        let base = GlobalLock(handle);
        if base.is_null() {
            GlobalFree(handle);
            let _ = CloseClipboard();
            return Err("GlobalLock failed".to_string());
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, base as *mut u8, bytes);
        let _ = GlobalUnlock(handle);
        if SetClipboardData(CF_UNICODETEXT as u32, handle).is_null() {
            GlobalFree(handle);
            let _ = CloseClipboard();
            return Err("SetClipboardData failed".to_string());
        }
        let _ = CloseClipboard();
    }
    Ok(())
}

/// Work area (screen without the taskbar) of the monitor holding a point.
pub fn work_area_at(x: i32, y: i32) -> Option<(i32, i32, i32, i32)> {
    // SAFETY: plain queries on a live monitor handle.
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        if monitor.is_null() {
            return None;
        }
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return None;
        }
        Some((
            info.rcWork.left,
            info.rcWork.top,
            info.rcWork.right,
            info.rcWork.bottom,
        ))
    }
}
/// Pull a window rectangle back inside the work area of its monitor.
pub fn clamp_to_work_area(x: i32, y: i32, width: i32, height: i32) -> (i32, i32) {
    match work_area_at(x + width / 2, y + height / 2) {
        Some((left, top, right, bottom)) => (x.min(right - width).max(left), y.min(bottom - height).max(top)),
        None => (x, y),
    }
}
/// All active displays, in enumeration order.
pub fn enumerate_monitors() -> Vec<Monitor> {
    let mut out: Vec<Monitor> = Vec::new();
    // SAFETY: the callback only writes into `out`, which outlives the call.
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(enum_proc),
            &mut out as *mut Vec<Monitor> as LPARAM,
        );
    }
    out
}

unsafe extern "system" fn enum_proc(hmonitor: HMONITOR, _hdc: HDC, _clip: *mut RECT, data: LPARAM) -> BOOL {
    // SAFETY: `data` is the `&mut Vec<Monitor>` passed to EnumDisplayMonitors.
    let out = unsafe { &mut *(data as *mut Vec<Monitor>) };
    if let Some(monitor) = read_monitor(hmonitor) {
        out.push(monitor);
    }
    TRUE // keep enumerating
}

fn read_monitor(hmonitor: HMONITOR) -> Option<Monitor> {
    // SAFETY: MONITORINFOEXW is a plain-old-data struct; all-zero is valid.
    let mut info: MONITORINFOEXW = unsafe { std::mem::zeroed() };
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: cbSize is set and `info` is correctly sized/aligned.
    let ok = unsafe { GetMonitorInfoW(hmonitor, &mut info.monitorInfo) };
    if ok == 0 {
        return None;
    }
    let len = info
        .szDevice
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(info.szDevice.len());
    let device = String::from_utf16_lossy(&info.szDevice[..len]);

    Some(Monitor {
        rect: Rect::new(
            info.monitorInfo.rcMonitor.left,
            info.monitorInfo.rcMonitor.top,
            info.monitorInfo.rcMonitor.right,
            info.monitorInfo.rcMonitor.bottom,
        ),
        work: Rect::new(
            info.monitorInfo.rcWork.left,
            info.monitorInfo.rcWork.top,
            info.monitorInfo.rcWork.right,
            info.monitorInfo.rcWork.bottom,
        ),
        primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        device,
    })
}

/// Probe backed by the real desktop.
pub struct SystemProbe;

impl EdgeProbe for SystemProbe {
    fn covered(&self, x: i32, y: i32) -> bool {
        point_on_monitor(x, y)
    }
}

// ---------------------------------------------------------------------------
// Input, guards and cursor helpers
// ---------------------------------------------------------------------------

/// Send `Win+Ctrl+Left/Right`.
///
/// Returns `false` when Windows rejected the injection — most commonly because
/// the foreground window belongs to an elevated process (UIPI). The caller is
/// expected to surface that once instead of failing silently.
pub fn send_desktop_switch(direction: Direction) -> bool {
    let arrow = match direction {
        Direction::Prev => VK_LEFT,
        Direction::Next => VK_RIGHT,
    };
    send_chord(arrow)
}

/// One chord, sent in three batches.
///
/// Submitting all events in a single `SendInput` call is not reliable for
/// shell hotkeys: Explorer's hotkey state machine has not seen the modifiers
/// yet when the final key arrives, so `Win+Ctrl+D` is swallowed. A short gap
/// between "modifiers down" and "key press" mirrors what a human types.
fn send_chord(key: u16) -> bool {
    let modifiers_down = [key_input(VK_LWIN, false), key_input(VK_CONTROL, false)];
    let mut ok = send_inputs(&modifiers_down);
    thread::sleep(Duration::from_millis(30));

    let press = [key_input(key, false), key_input(key, true)];
    ok &= send_inputs(&press);
    thread::sleep(Duration::from_millis(20));

    // Always release the modifiers, even if the press failed half-way.
    let modifiers_up = [key_input(VK_CONTROL, true), key_input(VK_LWIN, true)];
    ok &= send_inputs(&modifiers_up);
    ok
}

fn send_inputs(inputs: &[INPUT]) -> bool {
    // SAFETY: the slice is valid for `len` INPUT structures.
    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        )
    };
    sent == inputs.len() as u32
}

/// Number of virtual desktops Explorer knows about.
///
/// Explorer stores one 16-byte GUID per desktop under
/// `HKCU\...\Explorer\VirtualDesktops\VirtualDesktopIDs`. This is not a formal
/// API, but it is the least invasive way to answer "is there even a second
/// desktop?" without the undocumented `ImmersiveShell` COM interfaces.
/// Returns `None` when the value is missing or malformed.
pub fn virtual_desktop_count() -> Option<usize> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    let key = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Explorer\VirtualDesktops")
        .ok()?;
    let ids = key.get_raw_value("VirtualDesktopIDs").ok()?.bytes;
    if ids.is_empty() {
        None
    } else {
        Some(ids.len() / 16)
    }
}

/// Desktop count plus the 1-based index of the active one.
///
/// Both come from the same registry key, so they are consistent with each other.
pub fn virtual_desktop_state() -> Option<(usize, usize)> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    let key = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Explorer\VirtualDesktops")
        .ok()?;
    let ids = key.get_raw_value("VirtualDesktopIDs").ok()?.bytes;
    if ids.is_empty() {
        return None;
    }
    let count = ids.len() / 16;
    let current = key.get_raw_value("CurrentVirtualDesktop").ok()?.bytes;
    let index = ids
        .chunks_exact(16)
        .position(|chunk| chunk == current.as_ref())
        .map(|position| position + 1)?;
    Some((count, index))
}

/// GUID of the desktop that is currently active.
pub fn current_desktop_id() -> Option<Vec<u8>> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    let key = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Explorer\VirtualDesktops")
        .ok()?;
    let ids = key.get_raw_value("CurrentVirtualDesktop").ok()?.bytes;
    (!ids.is_empty()).then(|| ids.into_owned())
}

/// GUID of another virtual desktop (not the active one); `None` when there is only one.
///
/// 自检用：把窗口挪走再叫回来，验证「窗口停在别的桌面」这条路径。
pub fn other_desktop_id() -> Option<Vec<u8>> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    let key = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Explorer\VirtualDesktops")
        .ok()?;
    let all = key.get_raw_value("VirtualDesktopIDs").ok()?.bytes;
    let current = key.get_raw_value("CurrentVirtualDesktop").ok()?.bytes;
    if current.len() < 16 {
        return None;
    }
    all.chunks_exact(16)
        .find(|id| *id != &current[..16])
        .map(<[u8]>::to_vec)
}

/// Create a new virtual desktop (Win+Ctrl+D). Windows switches to it.
pub fn create_virtual_desktop() -> bool {
    send_chord(VK_D)
}

fn key_input(vk: u16, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if key_up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn unicode_input(unit: u16, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: 0,
                wScan: unit,
                dwFlags: KEYEVENTF_UNICODE | if key_up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Type text into the focused window with unicode input.
///
/// The clipboard is never touched, so sending a note cannot destroy whatever
/// the user had copied. Classic edit controls and Chromium inputs both accept
/// the resulting `WM_CHAR`.
pub fn type_text(text: &str) -> bool {
    let mut buf = [0u16; 2];
    for ch in text.chars() {
        // 换行和制表符不能当普通字符发：U+000A / U+0009 走 Unicode 输入时多数
        // 控件直接丢掉（记事本会把整段笔记挤成一行），得真的敲一下回车 / Tab。
        let ok = match ch {
            '\n' => send_keys(VK_RETURN),
            '\t' => send_keys(VK_TAB),
            _ => ch.encode_utf16(&mut buf).iter().all(|unit| {
                let inputs = [unicode_input(*unit, false), unicode_input(*unit, true)];
                // SAFETY: two valid INPUT structures.
                unsafe { SendInput(2, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32) == 2 }
            }),
        };
        if !ok {
            return false;
        }
        thread::sleep(Duration::from_millis(3));
    }
    true
}

/// 三个锁定键的当前状态：(NumLock, CapsLock, ScrollLock)。
/// 低字节的奇偶位就是「灯亮没亮」，和真实键盘上的三颗指示灯一致。
pub fn lock_state() -> (bool, bool, bool) {
    let read = |vk: u16| unsafe { GetKeyState(vk as i32) & 1 != 0 };
    (read(0x90), read(0x14), read(0x91))
}

/// 按下若干修饰键、敲一下 `vk`、再统一松开——虚拟键盘用。
///
/// 一次 SendInput 发完：中间不会被别的输入插进来，Shift+字母也不会变成
/// 「先按下 Shift、隔一会儿才按键」那种怪异节奏。
pub fn send_key_with_modifiers(vk: u16, modifiers: &[u16]) -> bool {
    let mut inputs = Vec::with_capacity(modifiers.len() * 2 + 2);
    for modifier in modifiers {
        inputs.push(key_input(*modifier, false));
    }
    inputs.push(key_input(vk, false));
    inputs.push(key_input(vk, true));
    for modifier in modifiers.iter().rev() {
        inputs.push(key_input(*modifier, true));
    }
    send_inputs(&inputs)
}

/// 按一下某个虚拟键（不进输入法，也不算字符）。
fn send_keys(vk: u16) -> bool {
    let inputs = [key_input(vk, false), key_input(vk, true)];
    // SAFETY: two valid INPUT structures.
    unsafe { SendInput(2, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32) == 2 }
}

/// 光标底下是不是「打开 / 保存 / 选择文件夹」这类系统对话框；是就返回它的顶层窗口。
///
/// 认法三样齐了才算：窗口类 `#32770`、底部有一个真正的路径输入框（文件对话框是
/// id 1148 的「文件名」框，「选择文件夹」是 id 1152 的「文件夹」框）、并且画着
/// Shell 的 DirectUI 内容区。自己画的对话框凑不齐这三样。
/// 和 `file_dialog_at` 一样判断「光标下是不是文件对话框」，但**不发任何消息**。
///
/// 给 OLE 的 `QueryContinueDrag` 用：它跑在拖拽的模态循环里，此时目标窗口的
/// 线程可能正在回调我们的数据对象（等我们这边返回）。如果这里再用
/// `WindowFromPoint` 给对方发 `WM_NCHITTEST`，就是两边互相等——资源管理器
/// 和我们都卡住。所以走按 z-order 找矩形那条纯查询路径，代价是遇到点击穿透的
/// 全屏覆盖窗口时可能判不出来（那种情况下只是不取消，退化成原来的行为）。
pub fn file_dialog_at_quiet(x: i32, y: i32) -> Option<isize> {
    let root = top_window_at(x, y)?;
    is_file_dialog(root as isize).then_some(root as isize)
}

pub fn file_dialog_at(x: i32, y: i32) -> Option<isize> {
    use windows_sys::Win32::UI::WindowsAndMessaging::WindowFromPoint;

    // 和 is_desktop_at 同一个口径：按 z-order 找矩形会被「点击穿透的全屏窗口」
    // 骗过去（本机就有一个盖满整屏的 CoreWindow），WindowFromPoint 会跳过它们。
    // SAFETY: 纯查询。
    unsafe {
        let under = WindowFromPoint(POINT { x, y });
        if under.is_null() {
            return None;
        }
        let root = GetAncestor(under, GA_ROOT);
        let root = if root.is_null() { under } else { root };
        is_file_dialog(root as isize).then_some(root as isize)
    }
}

/// 当前前台窗口。
pub fn foreground_window() -> isize {
    // SAFETY: 纯查询。
    unsafe { GetForegroundWindow() as isize }
}

/// 前台这个窗口是不是「打开」文件对话框（上传、选文件那种）。
///
/// 只认「打开」：另存为和「选择文件夹」里贴一张图片没有意义。
pub fn is_file_open_dialog(hwnd: isize) -> bool {
    if !is_file_dialog(hwnd) {
        return false;
    }
    let dialog = hwnd as HWND;
    // SAFETY: 纯查询。
    let ok = unsafe { GetDlgItem(dialog, 1) };
    if ok.is_null() {
        return false;
    }
    let text = window_text(ok).to_lowercase();
    text.contains("打开") || text.contains("open")
}

/// 窗口文字（拿不到就是空串）。
fn window_text(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    // SAFETY: 缓冲区在调用期间有效。
    let copied = unsafe { GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
    if copied <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..copied as usize])
}

/// 模拟按一次 Ctrl+V：热键被我们截下来但剪贴板里其实没有图片时，把粘贴还回去。
pub fn send_ctrl_v() {
    let down = [key_input(VK_CONTROL, false), key_input(VK_V, false)];
    let up = [key_input(VK_V, true), key_input(VK_CONTROL, true)];
    let _ = send_inputs(&down);
    thread::sleep(Duration::from_millis(30));
    let _ = send_inputs(&up);
}

/// 「打开」对话框在前台、剪贴板里又是图片时，把 Ctrl+V 临时接管过来。
///
/// 很多网站的上传框只给一个系统「打开」对话框，没有「粘贴上传」；而截图之后最想
/// 做的偏偏就是 Ctrl+V。这里不装全局键盘钩子，只在**两个条件同时成立**时
/// `RegisterHotKey` 占住 Ctrl+V：前台是「打开」对话框，且剪贴板里有图片。
/// 条件一消失就立刻放开，其它时候 Ctrl+V 完全不受影响。
///
/// 按下时把图片存成临时文件，再把路径填进对话框并回车——文件对话框拿到一个文件
/// 路径就会选中并打开它，上传框也就拿到了这张图。
pub fn spawn_dialog_paste_watcher(paste_dir: PathBuf) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        MOD_CONTROL, RegisterHotKey, UnregisterHotKey, VK_V,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{MSG, PM_REMOVE, PeekMessageW, WM_HOTKEY};

    const HOTKEY_ID: i32 = 0x4842;

    thread::spawn(move || {
        let mut registered = false;
        let mut last_check = Instant::now() - Duration::from_secs(1);
        loop {
            // 热键消息投递到注册它的线程，这条线程自己泵。
            let mut message: MSG = unsafe { std::mem::zeroed() };
            // SAFETY: 只读线程消息队列，不转移所有权。
            while unsafe { PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
                if message.message == WM_HOTKEY && message.wParam == HOTKEY_ID as usize {
                    on_dialog_paste(&paste_dir);
                }
            }

            if last_check.elapsed() >= Duration::from_millis(250) {
                last_check = Instant::now();
                let want =
                    is_file_open_dialog(foreground_window()) && crate::shell_ops::clipboard_has_image();
                if want && !registered {
                    // SAFETY: 标准热键注册，句柄为空表示挂到本线程。
                    registered =
                        unsafe { RegisterHotKey(std::ptr::null_mut(), HOTKEY_ID, MOD_CONTROL, VK_V as u32) }
                            != 0;
                } else if !want && registered {
                    // SAFETY: 配对上面的注册。
                    unsafe {
                        UnregisterHotKey(std::ptr::null_mut(), HOTKEY_ID);
                    }
                    registered = false;
                }
            }
            thread::sleep(Duration::from_millis(30));
        }
    });
}

fn on_dialog_paste(paste_dir: &Path) {
    let dialog = foreground_window();
    if !is_file_open_dialog(dialog) {
        return;
    }
    if !crate::shell_ops::clipboard_has_image() {
        // 这中间剪贴板变了：把这次粘贴还给对话框。
        send_ctrl_v();
        return;
    }
    match crate::shell_ops::save_clipboard_image(paste_dir) {
        Ok(Some(path)) => {
            log::info!("dialog paste: {} -> dialog {dialog:#x}", path.display());
            if let Err(error) = submit_dialog_path(dialog, &path, false) {
                log::warn!("dialog paste: submit failed: {error}");
            }
        }
        Ok(None) => log::warn!("dialog paste: clipboard has no image after all"),
        Err(error) => log::warn!("dialog paste: save failed: {error}"),
    }
}

/// 这个窗口是不是「打开 / 保存 / 选择文件夹」对话框（按窗口本身判断，不看坐标）。
pub fn is_file_dialog(hwnd: isize) -> bool {
    let dialog = hwnd as HWND;
    if dialog.is_null() {
        return false;
    }
    // SAFETY: 纯查询。
    unsafe {
        let mut buffer = [0u16; 64];
        let copied = GetClassNameW(dialog, buffer.as_mut_ptr(), buffer.len() as i32);
        if copied <= 0 || String::from_utf16_lossy(&buffer[..copied as usize]) != "#32770" {
            return false;
        }
    }
    find_dialog_edit(dialog).is_some() && has_child_class(dialog, "DirectUIHWND")
}

/// 对话框底部那个填路径的输入框。
///
/// 文件对话框里它在「文件名」下拉框里面（id 1148），「选择文件夹」对话框里是
/// 一个单独的输入框（id 1152）。两个 id 都认，认到的是真正能写字的那一层 `Edit`。
fn find_dialog_edit(dialog: HWND) -> Option<HWND> {
    struct Search {
        found: HWND,
    }

    unsafe fn class_is(hwnd: HWND, want: &str) -> bool {
        let mut buffer = [0u16; 32];
        let copied = unsafe { GetClassNameW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
        copied > 0 && String::from_utf16_lossy(&buffer[..copied as usize]) == want
    }

    unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam 是调用方传进来的 `&mut Search`。
        let search = unsafe { &mut *(lparam as *mut Search) };
        if !unsafe { class_is(hwnd, "Edit") } {
            return TRUE;
        }
        let control = unsafe { GetDlgCtrlID(hwnd) };
        // 现代对话框（文件名框 1148）和「选择文件夹」（1152）直接认 id。
        let by_id = control == 1148 || control == 1152;
        // 经典模板里文件名是一个普通下拉框，输入框在它里面、id 是 1001：
        // 认「下拉框的直接子输入框」这条路。
        let in_combo = unsafe {
            let parent = GetParent(hwnd);
            !parent.is_null() && class_is(parent, "ComboBox")
        };
        if by_id || in_combo {
            search.found = hwnd;
            return 0;
        }
        TRUE
    }

    let mut search = Search {
        found: std::ptr::null_mut(),
    };
    // SAFETY: 回调只读窗口信息，`search` 在调用期间一直有效。
    unsafe {
        EnumChildWindows(dialog, Some(callback), &mut search as *mut Search as LPARAM);
    }
    (!search.found.is_null()).then_some(search.found)
}

/// 窗口里有没有某个类的子窗口（递归）。
fn has_child_class(parent: HWND, class: &str) -> bool {
    struct Search<'a> {
        class: &'a str,
        found: bool,
    }

    unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam 是调用方传进来的 `&mut Search`。
        let search = unsafe { &mut *(lparam as *mut Search) };
        let mut buffer = [0u16; 64];
        let copied = unsafe { GetClassNameW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
        if copied > 0 && String::from_utf16_lossy(&buffer[..copied as usize]) == search.class {
            search.found = true;
            return 0;
        }
        TRUE
    }

    let mut search = Search { class, found: false };
    // SAFETY: 回调只读窗口信息，`search` 在调用期间一直有效。
    unsafe {
        EnumChildWindows(parent, Some(callback), &mut search as *mut Search as LPARAM);
    }
    search.found
}

/// 光标底下最上层的可见顶层窗口。
///
/// 不用 `WindowFromPoint`：它会给候选窗口发 `WM_NCHITTEST`，对方线程正忙着
/// （比如刚处理完拖放的对话框）时调用方会一直等在那里——拖拽一结束主线程就卡死。
/// 按 Z 序枚举 + 比较窗口矩形是纯查询，不惊动任何别的线程。
pub fn top_window_at(x: i32, y: i32) -> Option<HWND> {
    struct Search {
        x: i32,
        y: i32,
        hit: HWND,
    }

    unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam 是调用方传进来的 `&mut Search`，只在这里用。
        let search = unsafe { &mut *(lparam as *mut Search) };
        if unsafe { IsWindowVisible(hwnd) } == 0 {
            return TRUE;
        }
        let mut rect: RECT = unsafe { std::mem::zeroed() };
        if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
            return TRUE;
        }
        if search.x >= rect.left && search.x < rect.right && search.y >= rect.top && search.y < rect.bottom {
            search.hit = hwnd;
            // EnumWindows 是自上而下的：第一个命中的就是最上面那个。
            return 0;
        }
        TRUE
    }

    let mut search = Search {
        x,
        y,
        hit: std::ptr::null_mut(),
    };
    // SAFETY: 回调只读窗口状态，`search` 在调用期间一直有效。
    unsafe {
        EnumWindows(Some(callback), &mut search as *mut Search as LPARAM);
    }
    (!search.hit.is_null()).then_some(search.hit)
}

/// 把文件对话框带到 `folder`：把路径写进它底部的输入框，再回车。
///
/// 这是照着同类工具（Lertaro / Listary 那一类）的做法来的：Windows 11 的对话框
/// 收到文件拖放什么都不做，但它们自己认「输入框里写了个路径 + 回车」。
/// 写框用 `WM_SETTEXT`（系统会替我们跨进程编组），回车用 `PostMessage`，
/// 不依赖模拟键盘输入，也不会把内容打进别的窗口。
///
/// 写完会读回来核对：权限不够时系统会静默丢掉 `WM_SETTEXT`，那时候就别回车了。
pub fn navigate_file_dialog(hwnd: isize, folder: &Path) -> Result<(), String> {
    submit_dialog_path(hwnd, folder, true)
}

/// 把任意路径写进对话框的输入框并提交；`as_folder` 时带结尾反斜杠。
///
/// 「打开」对话框拿到一个文件路径就会选中并打开它——剪贴板里的图片粘进上传框
/// 走的就是这条路（先把图片存成临时文件，再把路径交给对话框）。
pub fn submit_dialog_path(hwnd: isize, path: &Path, as_folder: bool) -> Result<(), String> {
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_RETURN};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetDlgCtrlID, GetParent, PostMessageW, SMTO_ABORTIFHUNG, SendMessageTimeoutW, SetForegroundWindow,
        WM_COMMAND, WM_GETTEXT, WM_KEYDOWN, WM_KEYUP, WM_SETTEXT,
    };

    const EN_CHANGE: u32 = 0x0300;

    let dialog = hwnd as HWND;
    if dialog.is_null() {
        return Err("没有对话框窗口".to_string());
    }
    let edit = find_dialog_edit(dialog).ok_or_else(|| "对话框里没有路径输入框".to_string())?;

    // 目录带结尾反斜杠：对话框据此知道「这是要进去的文件夹」，而不是一个文件名。
    // 对话框只认反斜杠：配置里的路径可能是正斜杠。
    let mut text = path.display().to_string().replace('/', "\\");
    if as_folder && !text.ends_with('\\') {
        text.push('\\');
    }

    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: 缓冲区以 NUL 结尾，调用期间一直有效；WM_SETTEXT 是系统替我们编组的消息。
    let written = unsafe {
        SendMessageTimeoutW(
            edit,
            WM_SETTEXT,
            0,
            wide.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            1500,
            std::ptr::null_mut(),
        )
    };
    if written == 0 {
        return Err("路径写不进对话框".to_string());
    }

    // 通知对话框「内容变了」：不通知的话「打开 / 选择文件夹」按钮还是灰的。
    // SAFETY: 只发一条命令消息，句柄都来自上面的查询。
    unsafe {
        let parent = GetParent(edit);
        if !parent.is_null() {
            let control = GetDlgCtrlID(edit) as u32;
            let command = ((EN_CHANGE << 16) | (control & 0xffff)) as usize;
            SendMessageTimeoutW(
                parent,
                WM_COMMAND,
                command,
                edit as isize,
                SMTO_ABORTIFHUNG,
                1500,
                std::ptr::null_mut(),
            );
        }
    }

    // 读回来核对：UIPI 拦下 WM_SETTEXT 时不会有任何报错，只会读到空。
    let mut buffer = [0u16; 1024];
    // SAFETY: 缓冲区在调用期间一直有效。
    let read = unsafe {
        SendMessageTimeoutW(
            edit,
            WM_GETTEXT,
            buffer.len(),
            buffer.as_mut_ptr() as isize,
            SMTO_ABORTIFHUNG,
            1500,
            std::ptr::null_mut(),
        )
    };
    let length = buffer.iter().position(|unit| *unit == 0).unwrap_or(0);
    let current = if read == 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buffer[..length])
    };
    if !current.eq_ignore_ascii_case(&text) {
        return Err(format!("路径没写进对话框（读回「{current}」）"));
    }

    // 回车。挂到输入框所在线程的输入队列上，焦点才放得进去。
    let edit_thread = unsafe { GetWindowThreadProcessId(edit, std::ptr::null_mut()) };
    let this_thread = unsafe { GetCurrentThreadId() };
    let attached = edit_thread != 0
        && edit_thread != this_thread
        && unsafe { AttachThreadInput(this_thread, edit_thread, 1) } != 0;
    // SAFETY: 句柄都有效；PostMessage 不等待，对话框忙也不会卡住我们。
    unsafe {
        SetForegroundWindow(dialog);
        SetFocus(edit);
        let edit_id = GetDlgCtrlID(edit);
        let modern = edit_id == 1152 || has_child_class(dialog, "ComboBoxEx32");
        if modern {
            // 现代对话框（文件名框 1148 / 选择文件夹 1152）：回车发给输入框。
            PostMessageW(edit, WM_KEYDOWN, VK_RETURN as usize, 0);
            PostMessageW(edit, WM_KEYUP, VK_RETURN as usize, 0);
        } else {
            // 经典模板（文件名是一个普通下拉框）：回车要发给下拉框本身，
            // 由它转给对话框的默认按钮，「输入框里是个目录」才会被解析成
            // 「进到这个目录」。
            thread::sleep(Duration::from_millis(120));
            let combo = GetParent(edit);
            if !combo.is_null() {
                PostMessageW(combo, WM_KEYDOWN, VK_RETURN as usize, 0);
                PostMessageW(combo, WM_KEYUP, VK_RETURN as usize, 0);
            }
        }
    }
    if attached {
        // SAFETY: 配对上面的挂接。
        unsafe {
            AttachThreadInput(this_thread, edit_thread, 0);
        }
    }
    Ok(())
}

/// Toggle `WS_EX_NOACTIVATE` on a window.
///
/// Enabled: clicks never steal focus from the chat app. Disabled: the window
/// can be focused, which editing inside it requires (a non-activating window
/// receives no keyboard input at all).
pub fn set_no_activate(hwnd: isize, enabled: bool) -> bool {
    // SAFETY: the caller passes a handle to our own window.
    unsafe {
        let style = GetWindowLongW(hwnd as _, GWL_EXSTYLE);
        let mut next = style | WS_EX_TOOLWINDOW as i32;
        next = if enabled {
            next | WS_EX_NOACTIVATE as i32
        } else {
            next & !(WS_EX_NOACTIVATE as i32)
        };
        SetWindowLongW(hwnd as _, GWL_EXSTYLE, next);
        // Ex-styles are cached per window; ask the frame to recompute so the
        // change applies without waiting for the next activation.
        SetWindowPos(
            hwnd as _,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
        );
        true
    }
}

/// What the picker reads back from the window under the cursor.
pub struct WindowInfo {
    pub process: String,
    pub title: String,
    pub class: String,
}

fn window_info(hwnd: HWND) -> Option<WindowInfo> {
    // SAFETY: the caller passes a valid window handle.
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let process = process_file_name(pid)?;
        let mut buffer = [0u16; 512];
        let copied = GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
        let title = if copied > 0 {
            String::from_utf16_lossy(&buffer[..copied as usize])
        } else {
            String::new()
        };
        let mut class_buffer = [0u16; 256];
        let class_copied = GetClassNameW(hwnd, class_buffer.as_mut_ptr(), class_buffer.len() as i32);
        let class = if class_copied > 0 {
            String::from_utf16_lossy(&class_buffer[..class_copied as usize])
        } else {
            String::new()
        };
        Some(WindowInfo {
            process,
            title,
            class,
        })
    }
}

/// Executable name, title and class of the window currently under the cursor.
///
/// Used by the "pick an app by clicking it" flow: the click lands on the target
/// window, and this reads back what the user aimed at.
pub fn window_under_cursor() -> Option<WindowInfo> {
    // SAFETY: plain queries on a handle returned by the system.
    unsafe {
        let mut point = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut point) == 0 {
            return None;
        }
        let hit = WindowFromPoint(point);
        if hit.is_null() {
            return None;
        }
        let root = GetAncestor(hit, GA_ROOT);
        let hwnd = if root.is_null() { hit } else { root };
        window_info(hwnd)
    }
}

/// 窗口句柄现在还有效吗：收藏的「发送」不能在目标窗口已经关掉之后乱输入。
pub fn window_valid(hwnd: isize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::IsWindow;
    if hwnd == 0 {
        return false;
    }
    // SAFETY: 标准窗口查询；无效句柄返回 0。
    unsafe { IsWindow(hwnd as HWND) != 0 }
}

/// 这个窗口属于本进程吗（呼出面板、内置网页都是自己的窗口，不能当发送目标）。
pub fn hwnd_is_current_process(hwnd: isize) -> bool {
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    if hwnd == 0 {
        return false;
    }
    let mut process = 0u32;
    // SAFETY: 标准查询；pid 指针有效。
    unsafe {
        GetWindowThreadProcessId(hwnd as HWND, &mut process);
        process == GetCurrentProcessId()
    }
}

/// 前台窗口的句柄：呼出面板撑走焦点前记下来，发送收藏时再还回去。
pub fn foreground_hwnd() -> Option<isize> {
    // SAFETY: plain query on a system handle.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() { None } else { Some(hwnd as isize) }
    }
}

/// Same data for the foreground window, used to match a configured target.
pub fn foreground_window_info() -> Option<WindowInfo> {
    // SAFETY: plain query.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return None;
        }
        window_info(hwnd)
    }
}

pub fn press_enter() -> bool {
    send_keys(VK_RETURN)
}

/// Bounds of the foreground window, in physical pixels.
pub fn foreground_window_rect() -> Option<Rect> {
    // SAFETY: plain out-parameter call.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return None;
        }
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return None;
        }
        Some(Rect::new(rect.left, rect.top, rect.right, rect.bottom))
    }
}

/// `true` while any mouse button is held down (dragging must never switch).
pub fn mouse_button_down() -> bool {
    [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].into_iter().any(|vk| {
        // SAFETY: plain query, no pointers.
        (unsafe { GetAsyncKeyState(vk as i32) } as u16) & 0x8000 != 0
    })
}

/// `true` when the cursor is over the taskbar (start button, tray, show-desktop).
pub fn cursor_over_taskbar(x: i32, y: i32) -> bool {
    // SAFETY: plain value in, window handle out.
    let hwnd = unsafe { WindowFromPoint(POINT { x, y }) };
    if hwnd.is_null() {
        return false;
    }
    matches!(
        window_class(hwnd).as_str(),
        "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "TrayNotifyWnd"
            | "MSTaskSwWClass"
            | "MSTaskListWClass"
            | "TaskListThumbnailWnd"
    )
}

/// `true` when the secure desktop is active (lock screen, UAC prompt).
///
/// `OpenInputDesktop` fails in that state, which is exactly the signal we want.
pub fn is_locked() -> bool {
    // SAFETY: handle is closed immediately below.
    let desktop = unsafe { OpenInputDesktop(0, 0, DESKTOP_READOBJECTS) };
    if desktop.is_null() {
        true
    } else {
        // SAFETY: the handle came from OpenInputDesktop.
        unsafe { CloseDesktop(desktop) };
        false
    }
}

/// Drag the window from its custom title bar.
///
/// A window without a system frame does not answer the caption drag, so the
/// title bar moves it from here: follow the cursor while the left button is
/// held, then stop.
pub fn start_manual_drag(hwnd: isize) {
    thread::spawn(move || {
        let hwnd = hwnd as HWND;
        let mut origin = POINT::default();
        let mut rect = RECT::default();
        // SAFETY: plain queries on a live window owned by this process.
        unsafe {
            if GetCursorPos(&mut origin) == 0 || GetWindowRect(hwnd, &mut rect) == 0 {
                return;
            }
        }
        loop {
            // SAFETY: same.
            if unsafe { GetAsyncKeyState(VK_LBUTTON as i32) } >= 0 {
                break;
            }
            let mut now = POINT::default();
            // SAFETY: same.
            unsafe {
                if GetCursorPos(&mut now) == 0 {
                    break;
                }
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    rect.left + (now.x - origin.x),
                    rect.top + (now.y - origin.y),
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            thread::sleep(Duration::from_millis(8));
        }
    });
}

/// Move a window immediately, without activation or z-order changes.
///
/// `WebviewWindow::set_position` goes through the Tauri event loop, which
/// adds a frame or two of latency; a follow loop needs the raw call.
pub fn move_window_now(hwnd: isize, x: i32, y: i32) {
    if hwnd == 0 {
        return;
    }
    // SAFETY: the handle is owned by this process and only repositioned.
    unsafe {
        SetWindowPos(
            hwnd as HWND,
            std::ptr::null_mut(),
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        );
    }
}
/// Move the cursor (used to nudge it back inside after a switch).
pub fn set_cursor_pos(x: i32, y: i32) -> bool {
    // SAFETY: plain values.
    unsafe { SetCursorPos(x, y) != 0 }
}

/// Windows accent color as `#rrggbb`.
///
/// DWM stores it as `0xAABBGGRR`. Achromatic accents (dark gray / black, which
/// many users pick) are rejected: tinting the UI with them looks muddy, so the
/// app keeps its own accent instead.
pub fn accent_color() -> Option<String> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    let key = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\DWM")
        .ok()?;
    let value: u32 = key.get_value("AccentColor").ok()?;
    format_accent(value)
}

fn format_accent(value: u32) -> Option<String> {
    let r = (value & 0xFF) as u8;
    let g = ((value >> 8) & 0xFF) as u8;
    let b = ((value >> 16) & 0xFF) as u8;
    let high = r.max(g).max(b);
    let low = r.min(g).min(b);
    if high - low < 24 {
        return None;
    }
    Some(format!("#{r:02x}{g:02x}{b:02x}"))
}

fn window_class(hwnd: HWND) -> String {
    let mut buffer = [0u16; 128];
    // SAFETY: buffer is valid for `len` UTF-16 units.
    let len = unsafe { GetClassNameW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..len as usize])
}

/// Executable file name (lowercase) of a process.
fn process_file_name(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    // SAFETY: the handle is closed on every path below.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut buffer = [0u16; 1024];
        let mut length = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut length);
        CloseHandle(handle);
        if ok == 0 {
            return None;
        }
        let path = OsString::from_wide(&buffer[..length as usize]);
        Path::new(&path)
            .file_name()
            .map(|name| name.to_string_lossy().to_lowercase())
    }
}

/// Executable name of the process owning the foreground window.
pub fn foreground_process_name() -> Option<String> {
    // SAFETY: plain handle/pid queries.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        process_file_name(pid)
    }
}

/// One visible application window, for the "add app to blacklist" picker.
pub struct AppEntry {
    pub name: String,
    pub title: String,
}

unsafe extern "system" fn collect_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` is the `&mut Vec<AppEntry>` passed to EnumWindows below.
    let entries = unsafe { &mut *(lparam as *mut Vec<AppEntry>) };

    if unsafe { IsWindowVisible(hwnd) } == 0 {
        return TRUE;
    }
    let length = unsafe { GetWindowTextLengthW(hwnd) };
    if length <= 0 {
        return TRUE;
    }
    let mut buffer = vec![0u16; length as usize + 1];
    let copied = unsafe { GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
    if copied <= 0 {
        return TRUE;
    }
    let title = OsString::from_wide(&buffer[..copied as usize])
        .to_string_lossy()
        .to_string();

    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if let Some(name) = process_file_name(pid) {
        if !entries.iter().any(|entry| entry.name == name) {
            entries.push(AppEntry { name, title });
        }
    }
    TRUE
}

/// Visible top-level windows, one entry per executable, sorted by name.
pub fn window_apps() -> Vec<AppEntry> {
    let mut entries: Vec<AppEntry> = Vec::new();
    // SAFETY: the callback only writes through the pointer we pass in.
    unsafe {
        EnumWindows(Some(collect_window), &mut entries as *mut Vec<AppEntry> as LPARAM);
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    entries
}

/// 把一个窗口顶到前台并给它键盘焦点。
///
/// Windows 有前台锁：进程不在前台时 `SetForegroundWindow` 往往只是闪一下任务栏。
/// 标准绕法是临时把自己挂到当前前台线程的输入队列上（`AttachThreadInput`），
/// 拿到输入所有权后再设置前台，最后解挂。启动器按快捷键必须立刻能打字，靠的就是它。
/// 注意：这里**不碰**显示状态。tao 自己缓存了一份窗口的 VISIBLE 标志，
/// 在外面直接 `ShowWindow` 会让缓存和真实状态对不上，之后 tao 的
/// `show()`/`hide()` 会因为「标志没变」直接空转 —— 用户看到的就是面板
/// 呼不出来（连续呼出呼入几次就必然复现）。显隐只走 `show_window`/`hide_window`。
/// 把窗口抢到前台并给它键盘焦点。
///
/// **必须在窗口自己所属的线程上调用**（对 Tauri 窗口就是主线程）。从别的线程调
/// `SetFocus` 等于跨线程发 WM_KILLFOCUS / WM_SETFOCUS，是同步的：调用方会一直等
/// 主线程处理完。连续呼出呼入时主线程正走在键盘消息里（tao 在里面持有
/// `KEY_EVENT_BUILDERS` 锁），两边一交叉就死锁——用户看到的是面板卡死、
/// 快捷键也没反应。调用方用 `run_on_main_thread` 把它排进主线程队列。
pub fn force_foreground(hwnd: isize) {
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    use windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow;
    if hwnd == 0 {
        return;
    }
    // SAFETY: 全是标准窗口/线程 API，句柄由调用方保证有效。
    unsafe {
        let target = hwnd as HWND;
        if SetForegroundWindow(target) != 0 {
            // 已经在窗口自己的线程上：SetFocus 是纯线程内的，不会卡。
            let _ = SetFocus(target);
            return;
        }
        // 前台锁拦住了：临时挂接当前前台线程的输入队列再试一次。
        // 只在前台线程不属于自己时才挂，挂完立刻摘掉。
        let foreground = GetForegroundWindow();
        let foreground_thread = if foreground.is_null() {
            0
        } else {
            GetWindowThreadProcessId(foreground, std::ptr::null_mut())
        };
        let this_thread = GetCurrentThreadId();
        let attached = foreground_thread != 0 && foreground_thread != this_thread;
        if attached {
            let _ = AttachThreadInput(foreground_thread, this_thread, 1);
        }
        let _ = SetForegroundWindow(target);
        let _ = SetFocus(target);
        if attached {
            let _ = AttachThreadInput(foreground_thread, this_thread, 0);
        }
    }
}

/// 把键盘焦点还给窗口里的 WebView2 子窗口。
///
/// 回收站 / 撤销这类系统操作会把焦点从 WebView 收回到顶层的「Tauri Window」：
/// 之后窗口虽然还在前台，按键却不再进页面（看起来就是紧接着按 Ctrl+Z 没反应）。
/// 只对顶层 `SetFocus` 修不好，得直接给 WebView2 的 `Chrome_WidgetWin_1` 焦点。
///
/// 和 `force_foreground` 一样**必须在窗口自己的线程上调用**。
pub fn focus_webview(parent: isize) {
    use std::sync::atomic::{AtomicIsize, Ordering};
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumChildWindows, GA_ROOT, GetAncestor, GetClassNameW, GetWindowThreadProcessId, IsWindow,
        IsWindowVisible,
    };
    // 内置网页也是同一个窗口类：记住上次真正用到的那个，别把焦点交给网页那一半。
    static REMEMBERED: AtomicIsize = AtomicIsize::new(0);
    if parent == 0 {
        return;
    }
    // SAFETY: lparam 是调用方传进来的 &mut HWND，活到枚举结束。
    extern "system" fn find(hwnd: HWND, lparam: isize) -> i32 {
        let found = unsafe { &mut *(lparam as *mut HWND) };
        let mut buffer = [0u16; 64];
        let len = unsafe { GetClassNameW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
        if len <= 0 {
            return 1;
        }
        let name = String::from_utf16_lossy(&buffer[..len as usize]);
        if name == "Chrome_WidgetWin_1" && unsafe { IsWindowVisible(hwnd) } != 0 {
            *found = hwnd;
            return 0;
        }
        1
    }
    // SAFETY: 标准窗口/线程 API，parent 由调用方保证是活着的窗口句柄。
    unsafe {
        let top = parent as HWND;
        let remembered = REMEMBERED.load(Ordering::Relaxed) as HWND;
        let mut found: HWND = std::ptr::null_mut();
        if !remembered.is_null() && IsWindow(remembered) != 0 && GetAncestor(remembered, GA_ROOT) == top {
            found = remembered;
        } else {
            EnumChildWindows(top, Some(find), &mut found as *mut HWND as isize);
        }
        if found.is_null() {
            return;
        }
        REMEMBERED.store(found as isize, Ordering::Relaxed);
        let target_thread = GetWindowThreadProcessId(found, std::ptr::null_mut());
        let this_thread = GetCurrentThreadId();
        let attached = target_thread != 0
            && target_thread != this_thread
            && AttachThreadInput(target_thread, this_thread, 1) != 0;
        let _ = SetFocus(found);
        if attached {
            let _ = AttachThreadInput(target_thread, this_thread, 0);
        }
    }
}

/// 窗口现在**真的**可见吗。
///
/// 不用 tao 的 `is_visible()`：那是它自己缓存的状态，一旦和真实窗口不一致
/// （外部改过显示状态、或者被别的窗口系统操作过），判断就会一直是错的。
pub fn window_visible(hwnd: isize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible;
    if hwnd == 0 {
        return false;
    }
    // SAFETY: 标准窗口查询；句柄无效时返回 0。
    unsafe { IsWindowVisible(hwnd as HWND) != 0 }
}

/// 直接把窗口显示出来 / 藏起来（兜底用：tao 的 show/hide 空转时纠正真实状态，
/// 让真实状态跟 tao 的缓存重新一致）。
pub fn show_window(hwnd: isize) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_SHOW, ShowWindow};
    if hwnd == 0 {
        return;
    }
    // SAFETY: 标准窗口操作。
    unsafe {
        ShowWindow(hwnd as HWND, SW_SHOW);
    }
}

/// 显示窗口但**不抢焦点**：便签从面板里钉出来时，用户还在面板上，键盘焦点不该跳走。
pub fn show_window_no_activate(hwnd: isize) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_SHOWNOACTIVATE, ShowWindow};
    if hwnd == 0 {
        return;
    }
    // SAFETY: 标准窗口操作。
    unsafe {
        ShowWindow(hwnd as HWND, SW_SHOWNOACTIVATE);
    }
}

pub fn hide_window(hwnd: isize) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};
    if hwnd == 0 {
        return;
    }
    // SAFETY: 标准窗口操作。
    unsafe {
        ShowWindow(hwnd as HWND, SW_HIDE);
    }
}

/// 让 Win11 给窗口剪圆角。
///
/// 面板是工具窗口（不占任务栏），系统不会自动给它圆角；之前靠 CSS 自己画，
/// 圆角外面那圈三角露出的是 WebView 的白底——深色主题下四个角就是四个白点，
/// 浅色主题下描边又被系统剪掉一截，看着和设置窗口不一样。
/// 这里直接让系统按和普通窗口一样的方式剪（8px）。
pub fn round_window_corners(hwnd: isize) -> bool {
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
    };
    if hwnd == 0 {
        return false;
    }
    let preference = DWMWCP_ROUND;
    // SAFETY: 只读一个 i32；Win10 上这个属性不存在，返回错误码，调用方忽略。
    let result = unsafe {
        DwmSetWindowAttribute(
            hwnd as HWND,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&preference as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        )
    };
    result == 0
}

/// 让窗口背后是系统的磨砂材质（亚克力 / 模糊背景）。
///
/// 两条路，按系统版本走：
/// - Win11 22H2+：客户区整块算进边框（`DwmExtendFrameIntoClientArea(-1)`），
///   再设 `DWMWA_SYSTEMBACKDROP_TYPE = DWMSBT_TRANSIENTWINDOW`（亚克力）。
/// - Win10 1809+：user32 的未公开接口 `SetWindowCompositionAttribute`，
///   `ACCENT_ENABLE_ACRYLICBLURBEHIND`。
///
/// **窗口本身保持不透明**：材质由 DWM 画在客户区后面，页面那边要把 WebView 的
/// 默认背景设成透明（`Webview::set_background_color(None→alpha 0)`）并让卡片色
/// 留出透明度，否则 WebView 自己的白底会把材质盖住。
///
/// 返回 true 表示材质真的上了；调用方据此决定页面用半透明还是纯色（Win10 上
/// 两条路都可能失败，那时退回原来的不透明卡片）。
pub fn acrylic(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    if accent_acrylic(hwnd) {
        return true;
    }
    dwm_acrylic(hwnd)
}

/// Win11 22H2+ 的系统背景材质。
fn dwm_acrylic(hwnd: isize) -> bool {
    use windows_sys::Win32::Graphics::Dwm::{
        DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DwmExtendFrameIntoClientArea,
        DwmSetWindowAttribute,
    };
    use windows_sys::Win32::UI::Controls::MARGINS;
    let margins = MARGINS {
        cxLeftWidth: -1,
        cxRightWidth: -1,
        cyTopHeight: -1,
        cyBottomHeight: -1,
    };
    let backdrop = DWMSBT_TRANSIENTWINDOW;
    // SAFETY: 两个调用都只读这几字节；老系统没有这个属性，返回错误码而已。
    unsafe {
        let _ = DwmExtendFrameIntoClientArea(hwnd as HWND, &margins);
        DwmSetWindowAttribute(
            hwnd as HWND,
            DWMWA_SYSTEMBACKDROP_TYPE as u32,
            (&backdrop as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        ) == 0
    }
}

/// 把背后的材质撤掉（设置里关掉磨砂时用）。
///
/// 上材质的两条路顺序试，撤的时候也不知道当初是哪条生效的，所以两条都撤：
/// DWM 那边的背景材质设回无、客户区边框收回去，重点把 Accent 关掉。
pub fn clear_acrylic(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    accent_policy(hwnd, 0); // ACCENT_DISABLED
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_SYSTEMBACKDROP_TYPE, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
    };
    use windows_sys::Win32::UI::Controls::MARGINS;
    let margins = MARGINS {
        cxLeftWidth: 0,
        cxRightWidth: 0,
        cyTopHeight: 0,
        cyBottomHeight: 0,
    };
    let none: i32 = 0; // DWMSBT_NONE
    // SAFETY: 都是只读这几字节的属性设置，失败返回错误码而已。
    unsafe {
        let _ = DwmExtendFrameIntoClientArea(hwnd as HWND, &margins);
        let _ = DwmSetWindowAttribute(
            hwnd as HWND,
            DWMWA_SYSTEMBACKDROP_TYPE as u32,
            (&none as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        );
    }
}

/// Win10 1809+ 的亚克力：user32 里没进头文件的接口，按地址取。
fn accent_acrylic(hwnd: isize) -> bool {
    accent_policy(hwnd, 4) // ACCENT_ENABLE_ACRYLICBLURBEHIND
}

/// 摆一份 accent 策略上去。`state` = 0 就是关掉。
fn accent_policy(hwnd: isize, state: i32) -> bool {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};

    #[repr(C)]
    struct AccentPolicy {
        state: i32,
        flags: i32,
        /// AABBGGRR。这里给一层很淡的白，真正的颜色由页面里的半透明色决定。
        gradient_color: u32,
        animation_id: i32,
    }
    #[repr(C)]
    struct WindowCompositionAttributeData {
        attribute: i32,
        data: *mut core::ffi::c_void,
        size: usize,
    }
    const WCA_ACCENT_POLICY: i32 = 19;

    // SAFETY: GetProcAddress 拿到的就是 SetWindowCompositionAttribute 的地址；
    // 结构和签名按社区通行的定义摆（这个接口没公开文档）。
    unsafe {
        let module = GetModuleHandleA(c"user32.dll".as_ptr().cast());
        if module.is_null() {
            return false;
        }
        let Some(entry) = GetProcAddress(module, c"SetWindowCompositionAttribute".as_ptr().cast()) else {
            return false;
        };
        let set: unsafe extern "system" fn(isize, *mut WindowCompositionAttributeData) -> i32 =
            std::mem::transmute(entry);
        let mut policy = AccentPolicy {
            state,
            flags: 0,
            gradient_color: 0x40_FF_FF_FF,
            animation_id: 0,
        };
        let mut data = WindowCompositionAttributeData {
            attribute: WCA_ACCENT_POLICY,
            data: (&mut policy as *mut AccentPolicy).cast(),
            size: std::mem::size_of::<AccentPolicy>(),
        };
        set(hwnd, &mut data) != 0
    }
}

/// 在主线程上初始化 OLE。窗口创建时要注册拖放目标，没有这个初始化的话
/// 外部拖进来的文件一个事件都不会有（看着就像「拖不进来」）。
pub fn init_ole() {
    // SAFETY: 重复初始化返回 S_FALSE，已经初始化过也没关系。
    unsafe {
        let result = OleInitialize(std::ptr::null());
        if result < 0 && result != RPC_E_CHANGED_MODE {
            log::warn!("ole: OleInitialize 0x{result:08x}");
        }
    }
}
/// 当前鼠标位置（屏幕坐标）。
pub fn cursor_position() -> (i32, i32) {
    // SAFETY: GetCursorPos 只写一个 POINT，失败时保留零值。
    unsafe {
        let mut point = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut point) != 0 {
            (point.x, point.y)
        } else {
            (0, 0)
        }
    }
}

/// 屏幕坐标 → 窗口客户区坐标（都是物理像素）。
///
/// 界面里判断「光标压在哪个格子 / 哪一行」用的是页面自己的客户区坐标。
/// 面板每次呼出都会挪到鼠标旁边，而页面里的 `window.screenX/screenY`
/// 在窗口被挪动后并不更新（实测停在第一次摆放的位置），前端拿它做减法
/// 会整体偏掉，拖着文件指哪都不亮。所以坐标在交给界面之前就换算好。
pub fn screen_to_client(hwnd: isize, x: i32, y: i32) -> (i32, i32) {
    // SAFETY: ScreenToClient 只写一个 POINT；失败时原样返回。
    unsafe {
        let mut point = POINT { x, y };
        if ScreenToClient(hwnd as *mut c_void, &mut point) != 0 {
            (point.x, point.y)
        } else {
            (x, y)
        }
    }
}

/// 左键还按着吗？拖拽结束时用来区分「松手放下」和「按 Esc 取消」。
pub fn left_button_down() -> bool {
    // SAFETY: GetAsyncKeyState 只读键盘状态。
    unsafe { GetAsyncKeyState(VK_LBUTTON as i32) < 0 }
}

/// Ctrl 按着吗？拖放松手时用来区分「复制」和「移动」。
pub fn ctrl_down() -> bool {
    // SAFETY: GetAsyncKeyState 只读键盘状态。
    unsafe { GetAsyncKeyState(VK_CONTROL as i32) < 0 }
}

/// Alt 按着吗？按住 Alt 时暂停格子移动 / 缩放的吸附（和 PecoFence 一致）。
pub fn alt_down() -> bool {
    // SAFETY: GetAsyncKeyState 只读键盘状态。
    unsafe { GetAsyncKeyState(VK_MENU as i32) < 0 }
}
/// 用系统默认程序打开一个文件或文件夹（和双击效果一致）。
pub fn open_path(path: &std::path::Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let target: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let verb: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: both strings are NUL-terminated and outlive the call.
    unsafe {
        let result = ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
        // ShellExecuteW 返回值 > 32 才算成功（老 API 的约定）。
        if result as isize <= 32 {
            return Err(format!("ShellExecuteW {}", result as isize));
        }
    }
    Ok(())
}

/// 用系统默认浏览器打开一个网页链接（便签里的 Markdown 链接）。
pub fn open_url(url: &str) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")) {
        return Err("只支持 http / https / mailto 链接".to_string());
    }
    let target: Vec<u16> = trimmed.encode_utf16().chain(std::iter::once(0)).collect();
    let verb: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: both strings are NUL-terminated and outlive the call.
    unsafe {
        let result = ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
        if result as isize <= 32 {
            return Err(format!("ShellExecuteW {}", result as isize));
        }
    }
    Ok(())
}

const IID_IDATAOBJECT: GUID = GUID::from_u128(0x0000_010E_0000_0000_C000_0000_0000_0046);
/// `IID_IShellFolder` —— 注意是 `14E6`，写成 `14E2` 会直接 `E_NOINTERFACE`。
const IID_ISHELLFOLDER: GUID = GUID::from_u128(0x0002_14E6_0000_0000_C000_0000_0000_0046);
/// 线程已经是别的单元模型时 `OleInitialize` 会返回这个，不算失败。
const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;

#[repr(C)]
struct IUnknownVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

fn release_object(object: *mut c_void) {
    // SAFETY: every COM object starts with its IUnknown vtable.
    unsafe {
        let vtbl = *(object as *mut *const IUnknownVtbl);
        ((*vtbl).release)(object);
    }
}

/// 让 Shell 生成数据对象：父文件夹 PIDL + 子项 PIDL。
///
/// 这条路踩过三个坑，记在这里免得再走一遍：
/// 1. `SHCreateDataObject(NULL, 完整 PIDL)` 得到的对象什么格式都不给（`GetData`
///    回 `DV_E_FORMATETC`），拖出去必然是 effect 0；
/// 2. `IShellItemArray::BindToHandler(BHID_DataObject)` 在本机回 `E_NOINTERFACE`；
/// 3. `SHBindToParent` 的 `IID_IShellFolder` 是 `000214E6`。
unsafe fn shell_data_object(paths: &[std::path::PathBuf]) -> Result<*mut c_void, String> {
    use std::os::windows::ffi::OsStrExt;
    if paths.is_empty() {
        return Err("nothing to drag".to_string());
    }
    unsafe {
        // 保持每个绝对 pidl 存活：child pidl 是指向它们的。
        let mut pidls: Vec<*mut ITEMIDLIST> = Vec::with_capacity(paths.len());
        let mut children: Vec<*const ITEMIDLIST> = Vec::with_capacity(paths.len());
        let mut folder: *mut c_void = std::ptr::null_mut();

        for (index, path) in paths.iter().enumerate() {
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
            let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
            let mut attributes: u32 = 0;
            let hr = SHParseDisplayName(wide.as_ptr(), std::ptr::null_mut(), &mut pidl, 0, &mut attributes);
            if hr < 0 || pidl.is_null() {
                for existing in &pidls {
                    CoTaskMemFree(*existing as *const c_void);
                }
                if !folder.is_null() {
                    release_object(folder);
                }
                return Err(format!("SHParseDisplayName 0x{hr:08x}"));
            }

            let mut this_folder: *mut c_void = std::ptr::null_mut();
            let mut child: *mut ITEMIDLIST = std::ptr::null_mut();
            let hr = SHBindToParent(pidl, &IID_ISHELLFOLDER, &mut this_folder, &mut child);
            if hr < 0 || child.is_null() {
                CoTaskMemFree(pidl as *const c_void);
                for existing in &pidls {
                    CoTaskMemFree(*existing as *const c_void);
                }
                if !folder.is_null() {
                    release_object(folder);
                }
                return Err(format!("SHBindToParent 0x{hr:08x}"));
            }
            if index == 0 {
                folder = this_folder;
            } else {
                // 只有第一个父目录会被用到；其余的接口释放掉。
                release_object(this_folder);
            }
            pidls.push(pidl);
            children.push(child as *const ITEMIDLIST);
        }

        let mut parent_pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        let hr = SHGetIDListFromObject(folder, &mut parent_pidl);
        release_object(folder);
        if hr < 0 || parent_pidl.is_null() {
            for existing in &pidls {
                CoTaskMemFree(*existing as *const c_void);
            }
            return Err(format!("SHGetIDListFromObject 0x{hr:08x}"));
        }

        let mut data: *mut c_void = std::ptr::null_mut();
        let hr = SHCreateDataObject(
            parent_pidl,
            children.len() as u32,
            children.as_ptr(),
            std::ptr::null_mut(),
            &IID_IDATAOBJECT,
            &mut data,
        );
        CoTaskMemFree(parent_pidl as *const c_void);
        for existing in &pidls {
            CoTaskMemFree(*existing as *const c_void);
        }
        if hr < 0 || data.is_null() {
            return Err(format!("SHCreateDataObject 0x{hr:08x}"));
        }
        Ok(data)
    }
}

/// 从窗口里把文件拖出去。必须在拥有窗口的线程上调用：OLE 的拖拽循环要靠那个
/// 窗口捕获鼠标。返回值里 `DROPEFFECT_MOVE`（2）表示目标把文件拿走了。
pub fn start_file_drag(paths: &[std::path::PathBuf]) -> Result<u32, String> {
    if paths.is_empty() {
        return Err("nothing to drag".to_string());
    }
    // SAFETY: 数据对象与拖拽源都有各自的引用计数，DoDragDrop 期间不会失效。
    unsafe {
        let init = OleInitialize(std::ptr::null());
        if init < 0 && init != RPC_E_CHANGED_MODE {
            return Err(format!("OleInitialize 0x{init:08x}"));
        }
        // 任意组合（可以跨目录）都做成一个数据对象；不行再退回「同一父目录那一组」。
        let data = match crate::shell_ops::data_object_for(paths) {
            Some(raw) => raw,
            None => {
                let parent = paths[0].parent().map(|p| p.to_path_buf());
                let same_parent: Vec<std::path::PathBuf> = match &parent {
                    Some(parent) => paths
                        .iter()
                        .filter(|path| path.parent() == Some(parent.as_path()))
                        .cloned()
                        .collect(),
                    None => vec![paths[0].clone()],
                };
                log::warn!(
                    "drag: shell item array failed, falling back to {} of {} item(s)",
                    same_parent.len(),
                    paths.len()
                );
                shell_data_object(&same_parent)?
            }
        };
        let source = Box::into_raw(Box::new(DropSource {
            vtbl: &DROP_SOURCE_VTBL,
            refs: 1,
        }));
        let mut effect: u32 = 0;
        let hr = DoDragDrop(
            data,
            source as *mut c_void,
            DROPEFFECT_COPY_VAL | DROPEFFECT_MOVE_VAL,
            &mut effect,
        );
        ds_release(source as *mut c_void);
        release_object(data);
        if hr < 0 {
            return Err(format!("DoDragDrop 0x{hr:08x}"));
        }
        // A cancelled drag may leave an earlier target's effect in the output.
        Ok(if hr == DRAGDROP_S_DROP { effect } else { 0 })
    }
}

mod shell;
pub use shell::{
    create_folder, create_text_file, delete_to_recycle_bin, foreground_is_current_process, rename_path,
    show_folder_background_menu, show_shell_context_menu, show_shell_context_menu_for,
};
mod desktop;
pub use desktop::{
    anchor_above_desktop, behind_desktop, current_thread_id, debug_desktop_lists, desktop_dir,
    desktop_icons_hidden, desktop_list_visible, desktop_raised_over_windows, desktop_selection_count,
    documents_dir, downloads_dir, floats_above_windows, foreground_is_desktop, foreground_is_shell,
    foreground_root, is_desktop_at, is_topmost, is_window_visible, minimized, monitor_at, restore_window,
    send_to_bottom, set_window_rect, set_window_visible, shell_icon_host, toggle_desktop_icons, top_class_at,
    window_class_name, window_pid, window_rect,
};

#[cfg(test)]
mod tests {
    use super::format_accent;

    #[test]
    fn accent_is_abgr() {
        // 0xAABBGGRR -> #rrggbb
        assert_eq!(format_accent(0xFFD77800).as_deref(), Some("#0078d7"));
    }

    #[test]
    fn achromatic_accent_is_ignored() {
        assert_eq!(format_accent(0xFF484A4C), None);
        assert_eq!(format_accent(0xFFFFFFFF), None);
    }
}
