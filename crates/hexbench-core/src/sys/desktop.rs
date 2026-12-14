use super::*;

// ---------------------------------------------------------------------------
// 桌面层：桌面格子的锚定与几何
// ---------------------------------------------------------------------------

pub(super) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub(super) fn class_name(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    // SAFETY: 标准窗口查询；句柄无效时返回 0。
    let copied = unsafe { GetClassNameW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
    if copied <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..copied as usize])
}

unsafe extern "system" fn host_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` 是调用方传进来的 `&mut (defview, out)`，活到枚举结束。
    unsafe {
        let (defview, out) = &mut *(lparam as *mut (*const u16, HWND));
        if class_name(hwnd) == "WorkerW"
            && !windows_sys::Win32::UI::WindowsAndMessaging::FindWindowExW(
                hwnd,
                std::ptr::null_mut(),
                *defview,
                std::ptr::null(),
            )
            .is_null()
        {
            *out = hwnd;
            return 0;
        }
    }
    1
}

/// 桌面图标宿主：`SHELLDLL_DefView` 所在的那个顶层窗口。
///
/// 24H2 之后 DefView 一直挂在 `Progman` 下；更早的版本它会被挪到某个顶层
/// `WorkerW` 下。这里每次现查、不缓存——Explorer 重启 / 切换桌面时层级会变，
/// 缓存一次就会把格子锚到已经不存在的窗口上。
pub fn shell_icon_host() -> isize {
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowExW, FindWindowW, GetShellWindow};
    let defview = wide("SHELLDLL_DefView");
    // SAFETY: 全是标准窗口查询。
    unsafe {
        // EnumWindows 只枚举顶层窗口；WorkerW 就是顶层宿主。
        let mut pair: (*const u16, HWND) = (defview.as_ptr(), std::ptr::null_mut());
        EnumWindows(Some(host_proc), &mut pair as *mut _ as LPARAM);
        let worker = pair.1;

        let shell = GetShellWindow();
        if !shell.is_null() && class_name(shell) == "Progman" {
            if !FindWindowExW(shell, std::ptr::null_mut(), defview.as_ptr(), std::ptr::null()).is_null() {
                return shell as isize;
            }
            if !worker.is_null() {
                return worker as isize;
            }
            // 新版 Windows 在 Explorer 重启的瞬间可能暂时没有 DefView：
            // 仍然锚到 Progman，比掉到 HWND_BOTTOM 更稳。
            return shell as isize;
        }
        if !worker.is_null() {
            return worker as isize;
        }
        let folder_view = wide("FolderView");
        let list = FindWindowW(std::ptr::null(), folder_view.as_ptr());
        if !list.is_null() {
            let root = GetAncestor(list, GA_ROOT);
            if !root.is_null() {
                return root as isize;
            }
        }
        0
    }
}

/// 桌面图标列表：`SHELLDLL_DefView` 里的 `SysListView32`。
fn desktop_list_view() -> Option<(HWND, HWND)> {
    use windows_sys::Win32::UI::WindowsAndMessaging::FindWindowExW;

    let host = shell_icon_host();
    if host == 0 {
        return None;
    }
    let defview_class = wide("SHELLDLL_DefView");
    let list_class = wide("SysListView32");
    // SAFETY: 全是标准窗口查询。
    unsafe {
        let defview = FindWindowExW(
            host as HWND,
            std::ptr::null_mut(),
            defview_class.as_ptr(),
            std::ptr::null(),
        );
        if defview.is_null() {
            return None;
        }
        let list = FindWindowExW(
            defview,
            std::ptr::null_mut(),
            list_class.as_ptr(),
            std::ptr::null(),
        );
        if list.is_null() {
            return None;
        }
        Some((defview, list))
    }
}

/// 自检用：把桌面相关的窗口列一遍（宿主、DefView、列表视图、图标数）。
pub fn debug_desktop_lists() -> String {
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumChildWindows, SendMessageW};

    const LVM_GETITEMCOUNT: u32 = 0x1004;

    unsafe extern "system" fn find_list(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam 是调用方传进来的 &mut HWND。
        let found = unsafe { &mut *(lparam as *mut HWND) };
        if class_name(hwnd) == "SysListView32" {
            *found = hwnd;
            return 0;
        }
        1
    }

    unsafe extern "system" fn find_defview(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: 同上。
        let found = unsafe { &mut *(lparam as *mut HWND) };
        if class_name(hwnd) == "SHELLDLL_DefView" {
            *found = hwnd;
            return 0;
        }
        1
    }

    struct Search {
        rows: Vec<String>,
    }

    unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam 是调用方传进来的 &mut Search。
        let search = unsafe { &mut *(lparam as *mut Search) };
        let class = class_name(hwnd);
        if class != "Progman" && class != "WorkerW" {
            return 1;
        }
        // SAFETY: 纯查询。
        unsafe {
            let mut list: HWND = std::ptr::null_mut();
            EnumChildWindows(hwnd, Some(find_list), &mut list as *mut HWND as LPARAM);
            let mut defview: HWND = if list.is_null() {
                std::ptr::null_mut()
            } else {
                GetParent(list)
            };
            if defview.is_null() {
                EnumChildWindows(hwnd, Some(find_defview), &mut defview as *mut HWND as LPARAM);
            }
            let count = if list.is_null() {
                -1
            } else {
                SendMessageW(list, LVM_GETITEMCOUNT, 0, 0) as i32
            };
            search.rows.push(format!(
                "{class} host={} defview={} visible={} list={} items={count}",
                hwnd as isize,
                defview as isize,
                IsWindowVisible(hwnd),
                list as isize
            ));
        }
        1
    }

    let mut search = Search { rows: Vec::new() };
    // SAFETY: 回调只读窗口信息。
    unsafe {
        EnumWindows(Some(callback), &mut search as *mut Search as LPARAM);
    }
    if search.rows.is_empty() {
        "none".to_string()
    } else {
        search.rows.join(" | ")
    }
}

/// 桌面图标列表当前是否可见（自检 / 排错用）。
pub fn desktop_list_visible() -> bool {
    let Some((_, list)) = desktop_list_view() else {
        return false;
    };
    // SAFETY: 纯查询。
    unsafe { IsWindowVisible(list) != 0 }
}

/// 这个点是不是落在桌面背景上（墙纸那层，不是别的窗口）。
/// 这个点是不是落在桌面上。
///
/// 用 `WindowFromPoint`，不是按 z-order 找矩形：桌面上常常盖着**点击穿透**的全屏
/// 助手窗口（本机就有一个 `Windows.UI.Core.CoreWindow`，标题「Windows 输入体验」，
/// 盖满整屏、`IsWindowVisible` 为真），按矩形找会把它当成最上层，于是一律判不出
/// 「这是桌面」。`WindowFromPoint` 会跳过这类透明窗口，直接落到桌面图标列表上
/// （参考实现 PecoFence 用的也是这个）。
pub fn is_desktop_at(x: i32, y: i32) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::WindowFromPoint;

    // SAFETY: 纯查询。
    unsafe {
        let under = WindowFromPoint(POINT { x, y });
        if under.is_null() {
            return false;
        }
        let root = GetAncestor(under, GA_ROOT);
        let root = if root.is_null() { under } else { root };
        let class = class_name(root);
        class == "Progman" || class == "WorkerW"
    }
}

/// 这个点实际落在哪个窗口上（自检 / 排错用）：返回「类名。
pub fn top_class_at(x: i32, y: i32) -> Option<String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::WindowFromPoint;

    // SAFETY: 纯查询。
    unsafe {
        let under = WindowFromPoint(POINT { x, y });
        if under.is_null() {
            return None;
        }
        let root = GetAncestor(under, GA_ROOT);
        let root = if root.is_null() { under } else { root };
        Some(class_name(root))
    }
}

/// 当前选中的桌面图标有几项。
///
/// 「这次点击是不是点在图标上」就靠它判断：点图标会选中它（选中有 1 项），
/// 点空白处会把选中清空（0 项）。Win11 的桌面图标已经不在 `SysListView32` 里，
/// UIA 也不把单个图标暴露出来，Shell 视图自己的选中集合是最可靠的口径。
pub fn desktop_selection_count() -> usize {
    use windows::Win32::UI::Shell::{IFolderView, SVGIO_SELECTION};
    use windows::core::Interface;

    let Ok(folder) = desktop_folder_view() else {
        return 0;
    };
    // SAFETY: 标准 Shell 查询。
    let count = folder
        .cast::<IFolderView>()
        .ok()
        .and_then(|view| unsafe { view.ItemCount(SVGIO_SELECTION) }.ok())
        .unwrap_or(0);
    count.max(0) as usize
}

/// 桌面视图（`IFolderView2`）：读 / 改「显示桌面图标」都走它。
fn desktop_folder_view() -> Result<windows::Win32::UI::Shell::IFolderView2, String> {
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, IServiceProvider};
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Shell::{
        IFolderView2, IShellBrowser, IShellView, SID_STopLevelBrowser, SWC_DESKTOP, SWFO_NEEDDISPATCH,
        ShellWindows,
    };
    use windows::core::Interface;

    // SAFETY: 当前线程的 COM 初始化可以重复调用；接口调用都是标准 Shell 查询。
    unsafe {
        let _ = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let shell: windows::Win32::UI::Shell::IShellWindows =
            CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).map_err(|error| error.to_string())?;
        // CSIDL_DESKTOP = 0：桌面视图。
        let location = VARIANT::from(0i32);
        let root = VARIANT::default();
        let mut hwnd = 0i32;
        let dispatch = shell
            .FindWindowSW(&location, &root, SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH)
            .map_err(|error| error.to_string())?;
        let provider: IServiceProvider = dispatch.cast().map_err(|error| error.to_string())?;
        let browser: IShellBrowser = provider
            .QueryService(&SID_STopLevelBrowser)
            .map_err(|error| error.to_string())?;
        let view: IShellView = browser
            .QueryActiveShellView()
            .map_err(|error| error.to_string())?;
        view.cast::<IFolderView2>().map_err(|error| error.to_string())
    }
}

/// 桌面图标现在是不是藏起来了。
pub fn desktop_icons_hidden() -> bool {
    use windows::Win32::UI::Shell::FWF_NOICONS;

    let Ok(folder) = desktop_folder_view() else {
        return false;
    };
    // SAFETY: 标准 Shell 查询。
    let flags = unsafe { folder.GetCurrentFolderFlags() }.unwrap_or(0);
    flags & FWF_NOICONS.0 as u32 != 0
}

/// 隐藏 / 恢复桌面图标。
///
/// 走 Shell 自己的视图接口（`IFolderView2::SetCurrentFolderFlags(FWF_NOICONS)`），
/// 和桌面右键菜单里那个「显示桌面图标」是同一个开关：切换后马上生效，也能读回当前值。
/// 之前试过向 `SHELLDLL_DefView` 发 `WM_COMMAND 0x7402`（老办法），Win11 上没反应。
pub fn toggle_desktop_icons() -> Result<(), String> {
    use windows::Win32::UI::Shell::FWF_NOICONS;

    let folder = desktop_folder_view()?;
    let no_icons = FWF_NOICONS.0 as u32;
    // SAFETY: 标准 Shell 查询 + 设置。
    unsafe {
        let flags = folder
            .GetCurrentFolderFlags()
            .map_err(|error| error.to_string())?;
        let hidden = flags & no_icons != 0;
        let next = if hidden { 0 } else { no_icons };
        folder
            .SetCurrentFolderFlags(no_icons, next)
            .map_err(|error| error.to_string())?;
        log::info!("desktop: icons {}", if hidden { "shown" } else { "hidden" });
    }
    Ok(())
}

/// 显示 / 隐藏一个窗口（不抢焦点、不改位置大小）。
///
/// 用 `SetWindowPos` 的 `SWP_SHOWWINDOW` / `SWP_HIDEWINDOW`，不用 `ShowWindow`：
/// 格子窗口上 `ShowWindow(SW_HIDE)` 会被抹掉（窗口自己那条显示路径会把它重新显示
/// 出来），`SetWindowPos` 这一条实测能把格子真正藏起来。
pub fn set_window_visible(hwnd: isize, visible: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetWindowPos,
    };

    if hwnd == 0 {
        return;
    }
    let visibility = if visible { SWP_SHOWWINDOW } else { SWP_HIDEWINDOW };
    // SAFETY: 句柄由调用方保证有效；只改可见性。
    unsafe {
        let _ = SetWindowPos(
            hwnd as HWND,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | visibility,
        );
    }
}

/// 把窗口放到所有普通窗口的最底下（桌面宿主之上）。
pub fn send_to_bottom(hwnd: isize) {
    use windows_sys::Win32::UI::WindowsAndMessaging::SetWindowPos;
    const HWND_BOTTOM: isize = -1;
    if hwnd == 0 {
        return;
    }
    // SAFETY: 标准窗口定位；尺寸和位置都不动。
    unsafe {
        SetWindowPos(
            hwnd as HWND,
            HWND_BOTTOM as HWND,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
    }
}

/// 把窗口插到桌面图标宿主**正上方**、普通窗口之下。
///
/// 这是成熟桌面小组件的做法（PecoFence / DeskBox）：纯 `HWND_BOTTOM` 在
/// Explorer 抬升桌面、Win+D 之后会被桌面盖住；锚在宿主上面则始终浮在壁纸和
/// 图标之上、被普通窗口盖住。失败时退回最底层，至少还看得见。
pub fn anchor_above_desktop(hwnd: isize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindow, SetWindowPos};
    const GW_HWNDPREV: u32 = 3;
    if hwnd == 0 {
        return false;
    }
    let host = shell_icon_host();
    if host == 0 {
        send_to_bottom(hwnd);
        return false;
    }
    // SAFETY: 标准 z-order 查询与定位。
    unsafe {
        // 插在宿主**正上方**：取宿主上邻的那一扇窗口当插入点，不管它现在
        // 可见不可见。以前这里会跳过不可见的窗口去找「第一个看得见的」，
        // 结果是：启动时某个程序正好最小化着，格子就插到了它的上面；那个
        // 程序一还原，格子就浮在了它前面——用户看到的就是「像置顶面板」。
        // 挨着宿主插，所有窗口（包括当时最小化的）都留在格子上面。
        let mut above = GetWindow(host as HWND, GW_HWNDPREV);
        // 宿主上面没有别的窗口：插在宿主正上方（传 null 会跑到最顶层，
        // 格子就会压住所有普通窗口）。
        if above.is_null() {
            above = host as HWND;
        } else if ex_topmost(above) && !ex_topmost(host as HWND) {
            // Win+D / 显示桌面会把桌面宿主抬到普通窗口上面，这时宿主正上方
            // 最近的那扇可见窗口是任务栏这类**置顶**窗口。拿它当插入点，
            // 格子自己也会被标成置顶——桌面落回去之后就永远浮在所有普通窗口
            // 上面了。这种时候直接贴在宿主上方，等桌面落回去再重锚。
            above = host as HWND;
        } else if above as isize == hwnd {
            // 已经紧贴在宿主上方，不要拿自己做锚点（SetWindowPos 会失败并
            // 退回最底层）。
            return true;
        }
        let insert_after = above;
        let ok = SetWindowPos(
            hwnd as HWND,
            insert_after,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
        if ok == 0 {
            send_to_bottom(hwnd);
            false
        } else {
            true
        }
    }
}

/// 窗口是不是置顶（WS_EX_TOPMOST）。
pub fn is_topmost(hwnd: isize) -> bool {
    hwnd != 0 && ex_topmost(hwnd as HWND)
}

fn ex_topmost(hwnd: HWND) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, GetWindowLongW, WS_EX_TOPMOST};
    // SAFETY: 标准窗口查询。
    let style = unsafe { GetWindowLongW(hwnd as _, GWL_EXSTYLE) };
    style & WS_EX_TOPMOST as i32 != 0
}

/// 格子是不是浮到了普通窗口上面（而不是紧贴着桌面宿主）。
///
/// 两种情况：
/// - 被标成了置顶。正常插在宿主上方是普通 z-order；只有「相对置顶窗口定位」
///   的 `SetWindowPos` 会顺手把它也变成置顶（Win+D 抬起桌面时最容易踩到）。
/// - z-order 里和宿主之间夹着一扇带标题的可见窗口——比如锚定时那个程序正好
///   最小化着，格子插到了它上面，它一还原格子就浮在它前面。
///
/// `siblings` 是其他格子窗口，夹在中间不算数。没有标题的辅助窗口（IME、
/// DWM 监听窗）不算，免得每次看门狗都白锚一遍。
pub fn floats_above_windows(hwnd: isize, siblings: &[isize]) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindow;
    const GW_HWNDNEXT: u32 = 2;
    let host = shell_icon_host();
    if hwnd == 0 || host == 0 {
        return false;
    }
    if is_topmost(hwnd) && !is_topmost(host) {
        return true;
    }
    let mut cursor = unsafe { GetWindow(hwnd as HWND, GW_HWNDNEXT) };
    let mut guard = 0;
    while !cursor.is_null() && guard < 4096 {
        if cursor as isize == host {
            return false;
        }
        if siblings.contains(&(cursor as isize)) {
            cursor = unsafe { GetWindow(cursor, GW_HWNDNEXT) };
            guard += 1;
            continue;
        }
        if visible_surface(cursor) && window_title(cursor).is_some() && !ex_topmost(cursor) {
            return true;
        }
        cursor = unsafe { GetWindow(cursor, GW_HWNDNEXT) };
        guard += 1;
    }
    false
}

fn window_title(hwnd: HWND) -> Option<String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowTextLengthW, GetWindowTextW};
    // SAFETY: 标准窗口查询；先问长度再按长度取，不会越界。
    unsafe {
        let length = GetWindowTextLengthW(hwnd);
        if length <= 0 {
            return None;
        }
        let mut buffer = vec![0u16; length as usize + 1];
        let copied = GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
        if copied <= 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buffer[..copied as usize]))
    }
}

fn visible_surface(hwnd: HWND) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible};
    // SAFETY: 标准窗口查询。
    unsafe {
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            return false;
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return false;
        }
        rect.right > rect.left && rect.bottom > rect.top
    }
}

/// 桌面宿主是不是跑到了格子上面（Win+D / 资源管理器抬升桌面之后）。
pub fn behind_desktop(hwnd: isize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindow;
    const GW_HWNDPREV: u32 = 3;
    if hwnd == 0 {
        return false;
    }
    let host = shell_icon_host();
    if host == 0 {
        return false;
    }
    // SAFETY: 只沿 z-order 链往上走，带步数上限防止环。
    unsafe {
        let mut cursor = GetWindow(hwnd as HWND, GW_HWNDPREV);
        let mut guard = 0;
        while !cursor.is_null() && guard < 4096 {
            if cursor as isize == host {
                return true;
            }
            cursor = GetWindow(cursor, GW_HWNDPREV);
            guard += 1;
        }
    }
    false
}

/// 前台窗口所属的顶层窗口（经过 `GA_ROOT`：菜单、弹出层都归到它的主窗口）。
pub fn foreground_root() -> isize {
    let Some(hwnd) = foreground_hwnd() else {
        return 0;
    };
    // SAFETY: 标准窗口查询。
    unsafe {
        let root = GetAncestor(hwnd as HWND, GA_ROOT);
        if root.is_null() { hwnd } else { root as isize }
    }
}

/// 窗口所属进程 id；句柄无效时是 0。
pub fn window_pid(hwnd: isize) -> u32 {
    if hwnd == 0 {
        return 0;
    }
    let mut pid = 0u32;
    // SAFETY: 标准窗口查询。
    unsafe { GetWindowThreadProcessId(hwnd as HWND, &mut pid) };
    pid
}

/// 窗口类名。
pub fn window_class_name(hwnd: isize) -> String {
    if hwnd == 0 {
        return String::new();
    }
    class_name(hwnd as HWND)
}

/// 前台是不是资源管理器抬起来的桌面窗口。
///
/// Win+D / 「显示桌面」不最小化任何窗口：资源管理器把 `Progman`（24H2 之后）
/// 或图标所在的 `WorkerW`（更早的版本）抬到所有窗口上面并拿走前台。认出这一
/// 刻靠两件事——根窗口类是桌面类，并且和 shell 窗口同进程；只看类名不够，
/// 别的程序也能注册叫 WorkerW 的窗口。
pub fn foreground_is_desktop() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetShellWindow;
    let root = foreground_root();
    if root == 0 {
        return false;
    }
    let class = window_class_name(root);
    if class != "Progman" && class != "WorkerW" {
        return false;
    }
    // SAFETY: 标准窗口查询。
    let shell_pid = window_pid(unsafe { GetShellWindow() } as isize);
    shell_pid != 0 && window_pid(root) == shell_pid
}

/// 前台窗口是不是资源管理器的界面：桌面本身，或任务栏、桌面右键菜单、开始
/// 菜单这些 shell 窗口（同一个进程）。
///
/// 「显示桌面」之后用户往往还会点任务栏或者右键桌面——桌面还抬着，前台却换成
/// 了菜单 / 任务栏，这时格子仍应留在桌面后面。鼠标点到上面时，这些窗口都属于
/// Explorer 的进程。
pub fn foreground_is_shell() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetShellWindow;
    let root = foreground_root();
    if root == 0 {
        return false;
    }
    if foreground_is_desktop() {
        return true;
    }
    // SAFETY: 标准窗口查询。
    let shell_pid = window_pid(unsafe { GetShellWindow() } as isize);
    shell_pid != 0 && window_pid(root) == shell_pid
}

/// 桌面宿主是不是被抬到了所有普通窗口前面。
///
/// Win+D 先抬桌面、后换前台，中间有个很短的窗口：那一两毫秒里格子已经被压到
/// 宿主下面，前台却还是原来的程序。只看前台会错过这一刻，然后（「保持可见」
/// 模式下）把格子拉回桌面上面，此后再也认不出「显示桌面」了。宿主自己是不是
/// 在所有普通窗口前面，正好补上这个空档——任务栏这类置顶窗口不算，最小化的
/// 窗口也不算。
pub fn desktop_raised_over_windows() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindow;
    const GW_HWNDPREV: u32 = 3;
    let host = shell_icon_host();
    if host == 0 {
        return false;
    }
    // SAFETY: 只沿 z-order 链往上走，带步数上限防止环。
    unsafe {
        let mut cursor = GetWindow(host as HWND, GW_HWNDPREV);
        let mut guard = 0;
        while !cursor.is_null() && guard < 4096 {
            if visible_surface(cursor) && window_title(cursor).is_some() && !ex_topmost(cursor) {
                return false;
            }
            cursor = GetWindow(cursor, GW_HWNDPREV);
            guard += 1;
        }
    }
    true
}

pub fn window_rect(hwnd: isize) -> Option<Rect> {
    if hwnd == 0 {
        return None;
    }
    let mut rect = RECT::default();
    // SAFETY: 标准窗口查询。
    let ok = unsafe { GetWindowRect(hwnd as HWND, &mut rect) };
    if ok == 0 {
        return None;
    }
    Some(Rect::new(rect.left, rect.top, rect.right, rect.bottom))
}

/// `IsWindowVisible`：窗口自己（不含最小化状态）是否可见。
pub fn is_window_visible(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    // SAFETY: 标准窗口查询。
    unsafe { IsWindowVisible(hwnd as HWND) != 0 }
}

/// 直接摆窗口（物理像素）：不动 z-order、不激活。
pub fn set_window_rect(hwnd: isize, rect: Rect) {
    if hwnd == 0 {
        return;
    }
    // SAFETY: 标准窗口定位。
    unsafe {
        SetWindowPos(
            hwnd as HWND,
            std::ptr::null_mut(),
            rect.left,
            rect.top,
            rect.width().max(1),
            rect.height().max(1),
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

pub fn minimized(hwnd: isize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::IsIconic;
    if hwnd == 0 {
        return false;
    }
    // SAFETY: 标准窗口查询。
    unsafe { IsIconic(hwnd as HWND) != 0 }
}

/// Win+D 之后把窗口重新显示出来并锚回桌面层。
pub fn restore_window(hwnd: isize) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_SHOWNOACTIVATE, ShowWindow};
    if hwnd == 0 {
        return;
    }
    // SAFETY: 标准窗口操作；SW_SHOWNOACTIVATE 不会抢前台。
    unsafe {
        ShowWindow(hwnd as HWND, SW_SHOWNOACTIVATE);
    }
    anchor_above_desktop(hwnd);
}

/// A point's monitor.
pub fn monitor_at(x: i32, y: i32) -> Option<Monitor> {
    // SAFETY: 标准显示器查询。
    unsafe {
        let handle = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        if handle.is_null() {
            return None;
        }
        let mut info: MONITORINFOEXW = std::mem::zeroed();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(handle, &mut info.monitorInfo) == 0 {
            return None;
        }
        let len = info
            .szDevice
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(info.szDevice.len());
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
            device: String::from_utf16_lossy(&info.szDevice[..len]),
        })
    }
}

/// Windows 的「已知文件夹」（桌面 / 文档）。文档目录可能被 OneDrive 重定向，
/// 拼 `%USERPROFILE%\Documents` 不一定对，所以走系统 API。
fn known_folder(id: &GUID) -> Option<std::path::PathBuf> {
    unsafe {
        let mut wide: windows_sys::core::PWSTR = std::ptr::null_mut();
        // KF_FLAG_DEFAULT = 0；htoken 为空 = 当前用户。
        let hr = SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut wide);
        if hr < 0 || wide.is_null() {
            return None;
        }
        let mut len = 0usize;
        while len < 32_768 && *wide.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(wide, len);
        let path = std::path::PathBuf::from(OsString::from_wide(slice));
        CoTaskMemFree(wide as *const c_void);
        (!path.as_os_str().is_empty()).then_some(path)
    }
}

/// 系统桌面目录（Win+D 收起来的那个；不是桌面的某个快捷方式里）。
pub fn desktop_dir() -> Option<std::path::PathBuf> {
    known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_Desktop)
}

/// 「文档」目录。收纳盒的幕后目录默认放这儿：不是缓存区，清理软件不会误删。
pub fn documents_dir() -> Option<std::path::PathBuf> {
    known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_Documents)
}

/// 「下载」目录：整理规则最常用的来源。
pub fn downloads_dir() -> Option<std::path::PathBuf> {
    known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_Downloads)
}

/// 当前线程 id。拖放自测拿它和「登记拖放目标的线程」比：OLE 要求登记线程
/// 自己泵消息，登记到别的线程上，拖拽的一方会一直卡住。
pub fn current_thread_id() -> u32 {
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    // SAFETY: 无参数、无副作用。
    unsafe { GetCurrentThreadId() }
}
