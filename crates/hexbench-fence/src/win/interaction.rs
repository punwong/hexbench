use super::*;

// ---------- 窗口过程 ----------

// ---------- 交互：打开 / 右键菜单 / 标题菜单 ----------

/// 标题条右侧「更多」按钮的命中宽度（和 paint 里的三颗点对齐）。
pub(super) const DOTS_W: f32 = 34.0;
/// 标题条右侧视图切换按钮的宽度（图标居中画在里面）。
pub(super) const VIEW_W: f32 = 44.0;
/// 标题条右侧搜索按钮的宽度。
pub(super) const SEARCH_W: f32 = 34.0;

/// 列表视图顶部那一行列名的高度。
pub(super) const LIST_HEAD_H: f32 = 22.0;
/// 列表视图「修改时间」「大小」两列的宽度（100% 排版时；跟着 zoom 缩放）。
pub(super) const COL_TIME_W: f32 = 84.0;
pub(super) const COL_SIZE_W: f32 = 54.0;

const MENU_OPEN: u32 = 1;
const MENU_SORT_NAME: u32 = 2;
const MENU_SORT_MODIFIED: u32 = 3;
const MENU_HIDE: u32 = 4;
const MENU_DELETE: u32 = 5;
const MENU_CHANGE_FOLDER: u32 = 6;
const MENU_RUN_RULES: u32 = 7;
const MENU_RENAME: u32 = 8;
const MENU_LOCK: u32 = 9;
const MENU_SORT_SIZE: u32 = 10;
const MENU_SORT_TYPE: u32 = 11;

/// 单行 `EDIT` 的两条消息：`Win32_UI_Controls` 这个 feature 没开，值写在本地。
const EM_SETSEL_MSG: u32 = 0x00B1;
const EM_SETMARGINS_MSG: u32 = 0x00D3;
/// 左右各留 3px，字不要贴着边框。
const EDIT_MARGINS: isize = 0x0003_0003;
/// 搜索框左右各留 8px，和呼出面板搜索框的 padding 一致。
const FIELD_MARGINS: isize = 0x0008_0008;

fn cursor_screen() -> POINT {
    let mut point = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut point);
    }
    point
}

fn open_item(path: &str) {
    if let Err(error) = hexbench_core::sys::open_path(std::path::Path::new(path)) {
        log::warn!("native fence: 打开失败 {path}: {error}");
    }
}

/// 标题条「更多」菜单。返回 0 表示取消，否则是上面几个 MENU_* id。
///
/// 用系统菜单而不是自绘：Beta 阶段先保证可用、键盘和失焦关闭都由系统处理；
/// 等格子的自绘控件齐了再换成和网页一致的样子。
fn show_fence_menu(hwnd: HWND, fence: &FenceWindow, x: i32, y: i32) -> u32 {
    with_menu_focus(hwnd, || unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return 0;
        };
        let item = |id: u32, label: &str| {
            let text = HSTRING::from(label);
            let _ = AppendMenuW(menu, MF_STRING, id as usize, &text);
        };
        // 和网页版一样：「重命名格子」在最上面。
        item(MENU_RENAME, "重命名格子");
        // 收纳盒的幕后目录是应用自己的：不给「更换文件夹」，改成按规则收一次。
        if fence.is_bucket {
            item(MENU_OPEN, "打开收纳目录");
            if fence.rule_count > 0 {
                item(MENU_RUN_RULES, "按规则移入收纳盒");
            }
        } else {
            item(MENU_CHANGE_FOLDER, "更换文件夹…");
            item(MENU_OPEN, "在资源管理器中打开");
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        // 和网页版一样：当前排序键后面标方向，再点一次反转。
        let sort_label = |label: &str, key: &str| {
            if fence.sort_key != key {
                return label.to_string();
            }
            let arrow = if fence.sort_dir < 0 { "↓" } else { "↑" };
            format!("{label} {arrow}")
        };
        item(MENU_SORT_NAME, &sort_label("按名称排序", "name"));
        item(MENU_SORT_MODIFIED, &sort_label("按修改时间排序", "modified"));
        item(MENU_SORT_SIZE, &sort_label("按大小排序", "size"));
        item(MENU_SORT_TYPE, &sort_label("按类型排序", "type"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        item(
            MENU_LOCK,
            if fence.locked {
                "解锁位置"
            } else {
                "锁定位置"
            },
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        item(MENU_HIDE, "隐藏格子");
        item(MENU_DELETE, "删除格子");
        let command = TrackPopupMenuEx(
            menu,
            TPM_RETURNCMD.0 | TPM_NONOTIFY.0 | TPM_LEFTALIGN.0 | TPM_TOPALIGN.0,
            x,
            y,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
        command.0 as u32
    })
}

/// 删除格子前的确认框。用系统 MessageBox：格子的菜单本来就跑在窗口自己的
/// 线程上，这里不需要再搭一套对话框架；默认按钮落在「否」上，防止连按回车。
fn confirm_delete(hwnd: HWND, text: &str) -> bool {
    let text = HSTRING::from(text);
    let caption = HSTRING::from("删除格子");
    let result = unsafe {
        MessageBoxW(
            Some(hwnd),
            &text,
            &caption,
            MB_YESNO | MB_ICONWARNING | MB_TOPMOST | MB_SETFOREGROUND | MB_DEFBUTTON2,
        )
    };
    result == IDYES
}

/// 菜单期间临时让格子能成为前台。
///
/// `TrackPopupMenuEx` 要有输入焦点才能「点外面关掉 / 按 Esc 关掉」；`WS_EX_NOACTIVATE`
/// 的窗口永远拿不到焦点，菜单会变成一个只能等菜单项被点中的「幽灵」。菜单关掉后
/// 立刻恢复不抢焦点，并插回桌面图标上方。
fn with_menu_focus<T>(hwnd: HWND, show: impl FnOnce() -> T) -> T {
    let raw = hwnd.0 as isize;
    // 菜单关掉后把前台还给原来那个窗口；格子本身不该留下键盘焦点。
    let previous = unsafe { GetForegroundWindow() };
    hexbench_core::sys::set_no_activate(raw, false);
    hexbench_core::sys::force_foreground(raw);
    let result = show();
    hexbench_core::sys::set_no_activate(raw, true);
    hexbench_core::sys::anchor_above_desktop(raw);
    // 只在还停在格子上时把前台还回去。菜单项打开了别的窗口（资源管理器 / 照片）
    // 或者用户点别的窗口关掉菜单时，那个窗口才是他想要的，不要抢回来。
    let now = unsafe { GetForegroundWindow() };
    if !previous.is_invalid() && previous.0 != hwnd.0 && (now.0 == hwnd.0 || now.is_invalid()) {
        unsafe {
            let _ = SetForegroundWindow(previous);
        }
    }
    result
}

// ---------- 重命名：格子标题 / 条目 ----------

/// 改的是谁：格子标题，还是某个文件 / 文件夹的名字。
enum RenameTarget {
    Fence { id: String },
    Item { id: String, path: String },
}

/// 改名弹层的状态。弹层、输入框都挂同一个指针，窗口销毁时释放。
struct RenameEdit {
    popup: HWND,
    edit: HWND,
    /// 弹层关掉后把前台还给原来那个窗口。
    previous: HWND,
    target: RenameTarget,
    sink: EventSink,
    /// 打开时的文字：一个字没改就什么都不做。
    original: String,
    font: HFONT,
    brush: HBRUSH,
    bg: COLORREF,
    fg: COLORREF,
    old_proc: WNDPROC,
    /// 已经在收窗口：别在 `WM_KILLFOCUS` 里再来一次。
    closing: bool,
}

fn window_text(hwnd: HWND) -> String {
    let length = unsafe { GetWindowTextLengthW(hwnd) };
    if length <= 0 {
        return String::new();
    }
    let mut buffer = vec![0u16; length as usize + 1];
    let copied = unsafe { GetWindowTextW(hwnd, &mut buffer) };
    String::from_utf16_lossy(&buffer[..copied.max(0) as usize])
}

/// 结束改名：`commit` 为真就发事件，否则丢弃。
///
/// `restore_foreground` 只在「用户主动回车 / Esc」时为真；点到别处取消时那个窗口
/// 才是用户想要的，不要抢回来。
unsafe fn finish_rename(ptr: *mut RenameEdit, commit: bool, restore_foreground: bool) {
    unsafe {
        let state = &mut *ptr;
        if state.closing {
            return;
        }
        state.closing = true;
        if commit {
            let text = window_text(state.edit);
            let name = text.trim();
            if !name.is_empty() && name != state.original {
                match &state.target {
                    RenameTarget::Fence { id } => (state.sink)(Event::Rename {
                        id: id.clone(),
                        title: name.to_string(),
                    }),
                    RenameTarget::Item { id, path } => (state.sink)(Event::RenameItem {
                        id: id.clone(),
                        path: path.clone(),
                        name: name.to_string(),
                    }),
                }
            }
        }
        let popup = state.popup;
        let previous = state.previous;
        // `DestroyWindow` 会连带销毁子窗口，结构体在弹层的 `WM_NCDESTROY` 里释放。
        let _ = DestroyWindow(popup);
        if restore_foreground && !previous.is_invalid() {
            let _ = SetForegroundWindow(previous);
        }
    }
}

/// 输入框的子类过程：回车提交、Esc 取消、点到别处取消。
unsafe extern "system" fn rename_edit_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RenameEdit;
        if !ptr.is_null() {
            match msg {
                WM_KEYDOWN => {
                    let key = wparam.0 as u16;
                    if key == VK_RETURN.0 {
                        finish_rename(ptr, true, true);
                        return LRESULT(0);
                    }
                    if key == VK_ESCAPE.0 {
                        finish_rename(ptr, false, true);
                        return LRESULT(0);
                    }
                }
                WM_CHAR if wparam.0 == 13 || wparam.0 == 27 => {
                    // 回车 / Esc 上面已经处理过，别让 EDIT 再「叮」一声。
                    return LRESULT(0);
                }
                WM_KILLFOCUS => {
                    // 先让 EDIT 自己收尾（藏光标），再关弹层。
                    let result = if (*ptr).old_proc.is_some() {
                        CallWindowProcW((*ptr).old_proc, hwnd, msg, wparam, lparam)
                    } else {
                        LRESULT(0)
                    };
                    finish_rename(ptr, false, false);
                    return result;
                }
                _ => {}
            }
            if (*ptr).old_proc.is_some() {
                return CallWindowProcW((*ptr).old_proc, hwnd, msg, wparam, lparam);
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

/// 弹层的窗口过程：背景和输入框配色跟卡片一致，销毁时释放状态。
unsafe extern "system" fn rename_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RenameEdit;
        if !ptr.is_null() {
            match msg {
                WM_ERASEBKGND => {
                    let dc = HDC(wparam.0 as *mut core::ffi::c_void);
                    let mut rect = RECT::default();
                    let _ = GetClientRect(hwnd, &mut rect);
                    let _ = FillRect(dc, &rect, (*ptr).brush);
                    return LRESULT(1);
                }
                WM_CTLCOLOREDIT => {
                    let dc = HDC(wparam.0 as *mut core::ffi::c_void);
                    let _ = SetTextColor(dc, (*ptr).fg);
                    let _ = SetBkColor(dc, (*ptr).bg);
                    return LRESULT((*ptr).brush.0 as isize);
                }
                WM_NCDESTROY => {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    let state = Box::from_raw(ptr);
                    if !state.font.0.is_null() {
                        let _ = DeleteObject(HGDIOBJ(state.font.0));
                    }
                    if !state.brush.0.is_null() {
                        let _ = DeleteObject(HGDIOBJ(state.brush.0));
                    }
                }
                _ => {}
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

/// 一个「弹层 + 单行 EDIT」的现成组合：输入法、选区、剪贴板都交给系统 `EDIT`。
struct EditPopup {
    popup: HWND,
    edit: HWND,
    font: HFONT,
    brush: HBRUSH,
    bg: COLORREF,
    fg: COLORREF,
    /// 弹层出现前的那个窗口：回车 / Esc 之后把前台还回去。
    previous: HWND,
}

/// 建弹层和输入框（不显示、不给焦点，子类化和初始内容由调用方接）。
#[allow(clippy::too_many_arguments)]
unsafe fn create_edit_popup(
    class: PCWSTR,
    owner: HWND,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    text: &str,
    dark: bool,
    // 搜索框那种「填充块」样式：圆角、不画边框、左右留白和面板里一致。
    field: bool,
) -> Option<EditPopup> {
    unsafe {
        let module = GetModuleHandleW(None).ok()?;
        let style = if field {
            WS_POPUP | WS_CLIPSIBLINGS
        } else {
            WS_POPUP | WS_BORDER | WS_CLIPSIBLINGS
        };
        let popup = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class,
            w!(""),
            style,
            x,
            y,
            width,
            height,
            Some(owner),
            None,
            Some(module.into()),
            None,
        )
        .ok()?;
        let mut client = RECT::default();
        let _ = GetClientRect(popup, &mut client);
        let Ok(edit) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            &HSTRING::from(text),
            WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | ES_LEFT as u32 | ES_AUTOHSCROLL as u32),
            2,
            2,
            (client.right - 4).max(24),
            (client.bottom - 4).max(16),
            Some(popup),
            None,
            Some(module.into()),
            None,
        ) else {
            let _ = DestroyWindow(popup);
            return None;
        };
        let font = CreateFontW(
            -(height * 3 / 5).max(12),
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            DEFAULT_PITCH.0 as u32 | FF_DONTCARE.0 as u32,
            w!("Microsoft YaHei UI"),
        );
        // 搜索框用面板里那套填充色（浅色 #EFEFF1 / 深色 #232323）；
        // 改名框还是白底黑字，压在文件名上更好认。
        let (bg, fg) = match (field, dark) {
            (true, true) => (COLORREF(0x0023_2323), COLORREF(0x00EC_ECEC)),
            // COLORREF 是 0x00BBGGRR：#EFEFF1 写成 0x00F1EFEF。
            (true, false) => (COLORREF(0x00F1_EFEF), COLORREF(0x000D_0D0D)),
            (false, true) => (COLORREF(0x0032_3235), COLORREF(0x00F0_F0F0)),
            (false, false) => (COLORREF(0x00FF_FFFF), COLORREF(0x001E_1E1E)),
        };
        let brush = CreateSolidBrush(bg);
        if field {
            // 和呼出面板的搜索框一样是圆角：系统按普通窗口那套 8px 剪。
            hexbench_core::sys::round_window_corners(popup.0 as isize);
        }
        let previous = GetForegroundWindow();
        let _ = SendMessageW(edit, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
        let _ = SendMessageW(
            edit,
            EM_SETMARGINS_MSG,
            Some(WPARAM(0x0003)),
            Some(LPARAM(if field { FIELD_MARGINS } else { EDIT_MARGINS })),
        );
        Some(EditPopup {
            popup,
            edit,
            font,
            brush,
            bg,
            fg,
            previous,
        })
    }
}

/// 在指定位置弹一个单行改名框。
#[allow(clippy::too_many_arguments)]
fn show_rename_box(
    owner: HWND,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    text: &str,
    select_to: Option<usize>,
    dark: bool,
    target: RenameTarget,
    sink: &EventSink,
) {
    unsafe {
        let Some(parts) = create_edit_popup(
            w!("HexBenchNativeFenceRename"),
            owner,
            x,
            y,
            width,
            height,
            text,
            dark,
            false,
        ) else {
            return;
        };
        let EditPopup {
            popup,
            edit,
            font,
            brush,
            bg,
            fg,
            previous,
        } = parts;
        let state = Box::new(RenameEdit {
            popup,
            edit,
            previous,
            target,
            sink: Arc::clone(sink),
            original: text.to_string(),
            font,
            brush,
            bg,
            fg,
            old_proc: None,
            closing: false,
        });
        let ptr = Box::into_raw(state);
        SetWindowLongPtrW(popup, GWLP_USERDATA, ptr as isize);
        SetWindowLongPtrW(edit, GWLP_USERDATA, ptr as isize);
        let old: WNDPROC = std::mem::transmute(GetWindowLongPtrW(edit, GWLP_WNDPROC));
        (*ptr).old_proc = old;
        SetWindowLongPtrW(
            edit,
            GWLP_WNDPROC,
            rename_edit_proc as *const () as usize as isize,
        );
        // 默认全选；文件把扩展名之前的部分选中，和资源管理器的改名一致。
        let end = select_to.map(|value| value as isize).unwrap_or(-1);
        let _ = SendMessageW(edit, EM_SETSEL_MSG, Some(WPARAM(0)), Some(LPARAM(end)));
        let _ = ShowWindow(popup, SW_SHOWNA);
        hexbench_core::sys::force_foreground(popup.0 as isize);
        let _ = SetFocus(Some(edit));
    }
}

/// 标题条搜索框的状态。
struct SearchEdit {
    popup: HWND,
    edit: HWND,
    /// 输入框属于哪一格：按它拿 `FenceWindow`，窗口没了就是空指针。
    fence: HWND,
    previous: HWND,
    font: HFONT,
    brush: HBRUSH,
    bg: COLORREF,
    fg: COLORREF,
    old_proc: WNDPROC,
    closing: bool,
}

/// 按窗口句柄找它自己的 `FenceWindow`：搜索框不属于格子窗口，得从宿主拿。
unsafe fn window_fence(hwnd: HWND) -> Option<&'static mut FenceWindow> {
    unsafe {
        let raw = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut FenceWindow;
        (!raw.is_null()).then(|| &mut *raw)
    }
}

/// 把输入框里的字当成筛选词应用下去。
unsafe fn apply_search(ptr: *mut SearchEdit) {
    unsafe {
        let text = window_text((*ptr).edit);
        let Some(fence) = window_fence((*ptr).fence) else {
            return;
        };
        if fence.filter == text {
            return;
        }
        fence.filter = text;
        fence.apply_filter();
        let engine = ENGINE.with(|cell| cell.get());
        if !engine.is_null() {
            let _ = fence.render(&(*engine).gpu);
        }
    }
}

/// 关掉搜索框。`clear` 为真时顺手把筛选清掉（按 Esc）。
unsafe fn close_search(ptr: *mut SearchEdit, clear: bool, restore_foreground: bool) {
    unsafe {
        let state = &mut *ptr;
        if state.closing {
            return;
        }
        if clear {
            let _ = SetWindowTextW(state.edit, w!(""));
            apply_search(ptr);
        }
        state.closing = true;
        let popup = state.popup;
        let previous = state.previous;
        let _ = DestroyWindow(popup);
        if restore_foreground && !previous.is_invalid() {
            let _ = SetForegroundWindow(previous);
        }
    }
}

/// 输入框的子类过程：每次改字都同步筛选；回车保留、Esc 清空。
unsafe extern "system" fn search_edit_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SearchEdit;
        if !ptr.is_null() {
            match msg {
                WM_KEYDOWN => {
                    let key = wparam.0 as u16;
                    if key == VK_RETURN.0 {
                        close_search(ptr, false, true);
                        return LRESULT(0);
                    }
                    if key == VK_ESCAPE.0 {
                        close_search(ptr, true, true);
                        return LRESULT(0);
                    }
                }
                WM_CHAR if wparam.0 == 13 || wparam.0 == 27 => {
                    // 回车 / Esc 上面已经处理过，别让 EDIT 再「叮」一声。
                    return LRESULT(0);
                }
                WM_KILLFOCUS => {
                    let result = if (*ptr).old_proc.is_some() {
                        CallWindowProcW((*ptr).old_proc, hwnd, msg, wparam, lparam)
                    } else {
                        LRESULT(0)
                    };
                    close_search(ptr, false, false);
                    return result;
                }
                _ => {}
            }
            if (*ptr).old_proc.is_some() {
                let result = CallWindowProcW((*ptr).old_proc, hwnd, msg, wparam, lparam);
                // 先让 EDIT 把字吞进去，再按最新内容筛。
                if matches!(msg, WM_CHAR | WM_KEYUP | WM_PASTE | WM_CUT | WM_CLEAR) {
                    apply_search(ptr);
                }
                return result;
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

/// 搜索弹层的窗口过程：配色跟卡片一致，销毁时释放状态。
unsafe extern "system" fn search_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SearchEdit;
        if !ptr.is_null() {
            match msg {
                WM_ERASEBKGND => {
                    let dc = HDC(wparam.0 as *mut core::ffi::c_void);
                    let mut rect = RECT::default();
                    let _ = GetClientRect(hwnd, &mut rect);
                    let _ = FillRect(dc, &rect, (*ptr).brush);
                    return LRESULT(1);
                }
                WM_CTLCOLOREDIT => {
                    let dc = HDC(wparam.0 as *mut core::ffi::c_void);
                    let _ = SetTextColor(dc, (*ptr).fg);
                    let _ = SetBkColor(dc, (*ptr).bg);
                    return LRESULT((*ptr).brush.0 as isize);
                }
                WM_NCDESTROY => {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    let state = Box::from_raw(ptr);
                    if let Some(fence) = window_fence(state.fence) {
                        fence.search_popup = None;
                        let engine = ENGINE.with(|cell| cell.get());
                        if !engine.is_null() {
                            let _ = fence.render(&(*engine).gpu);
                        }
                    }
                    if !state.font.0.is_null() {
                        let _ = DeleteObject(HGDIOBJ(state.font.0));
                    }
                    if !state.brush.0.is_null() {
                        let _ = DeleteObject(HGDIOBJ(state.brush.0));
                    }
                }
                _ => {}
            }
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

/// 标题条上的搜索框：点放大镜弹出来，边打边筛；再点一次或按 Esc 收起。
fn open_search(owner: HWND, fence: &mut FenceWindow) {
    // 已经开着：再点一次就收起来（筛选留着）。
    if let Some(popup) = fence.search_popup {
        unsafe {
            let _ = DestroyWindow(popup);
        }
        return;
    }
    unsafe {
        let mut rect = RECT::default();
        if GetWindowRect(owner, &mut rect).is_err() {
            return;
        }
        let scale = fence.scale.max(0.5);
        // 高度 26、圆角、填充底色都对着呼出面板的搜索框来。
        let height = (26.0 * scale).round().max(20.0) as i32;
        // 左侧让开文件夹图标 / 子目录的「‹」（和「重命名格子」的输入框一致）：
        // 从面包屑起点开始，整块盖住标题。以前从 12 开始，正好切在图标中间，
        // 左边会漏出一条没被盖住的图标边。
        let left = rect.left + (NAV_START * scale).round() as i32;
        let right = rect.left + ((fence.search_left() - 8.0) * scale).round() as i32;
        let top = rect.top + (((HEADER_H - 26.0) / 2.0) * scale).round() as i32;
        // 宽度跟着可用空间走：格子缩到最窄时也不能让输入框盖到右边的按钮上。
        let width = (right - left).max(24);
        let Some(parts) = create_edit_popup(
            w!("HexBenchNativeFenceSearch"),
            owner,
            left,
            top,
            width,
            height,
            &fence.filter,
            fence.dark,
            true,
        ) else {
            return;
        };
        let EditPopup {
            popup,
            edit,
            font,
            brush,
            bg,
            fg,
            previous,
        } = parts;
        let ptr = Box::into_raw(Box::new(SearchEdit {
            popup,
            edit,
            fence: owner,
            previous,
            font,
            brush,
            bg,
            fg,
            old_proc: None,
            closing: false,
        }));
        SetWindowLongPtrW(popup, GWLP_USERDATA, ptr as isize);
        SetWindowLongPtrW(edit, GWLP_USERDATA, ptr as isize);
        let old: WNDPROC = std::mem::transmute(GetWindowLongPtrW(edit, GWLP_WNDPROC));
        (*ptr).old_proc = old;
        SetWindowLongPtrW(
            edit,
            GWLP_WNDPROC,
            search_edit_proc as *const () as usize as isize,
        );
        fence.search_popup = Some(popup);
        let _ = SendMessageW(edit, EM_SETSEL_MSG, Some(WPARAM(0)), Some(LPARAM(-1)));
        let _ = ShowWindow(popup, SW_SHOWNA);
        hexbench_core::sys::force_foreground(popup.0 as isize);
        let _ = SetFocus(Some(edit));
    }
}

/// 点了条目之后让格子接过键盘：F2 改名、Delete 删除、Esc 取消。
///
/// 格子平时是 `WS_EX_NOACTIVATE`（点它不抢别的程序的焦点）。要收键盘就得临时
/// 去掉这个样式并拿到焦点；焦点一走就还回去（见 `end_keyboard`）。
/// 参考实现 PecoFence 也是这个模型：点条目开一次「focus session」，键盘全在里面处理。
fn begin_keyboard(hwnd: HWND, fence: &mut FenceWindow) {
    if fence.keyboard {
        return;
    }
    fence.keyboard = true;
    // 记下现在的前台窗口：结束会话时还给它，不然用户的按键会继续喂给格子。
    fence.keyboard_return = unsafe { GetForegroundWindow() };
    hexbench_core::sys::set_no_activate(hwnd.0 as isize, false);
    hexbench_core::sys::force_foreground(hwnd.0 as isize);
    unsafe {
        let _ = SetFocus(Some(hwnd));
    }
}

/// 焦点走了：结束这次键盘会话，并恢复「点格子不抢焦点」。
fn end_keyboard(hwnd: HWND, fence: &mut FenceWindow) {
    if !fence.keyboard {
        return;
    }
    fence.keyboard = false;
    hexbench_core::sys::set_no_activate(hwnd.0 as isize, true);
    // 把焦点还回原来那个窗口；还不了就让系统自己决定（下一个点击会归位）。
    let previous = std::mem::take(&mut fence.keyboard_return);
    if !previous.is_invalid() {
        unsafe {
            let _ = SetForegroundWindow(previous);
        }
    }
}

/// 某个路径在屏幕上的左上角（改名框定位用），顺带给出它是不是文件夹。
fn item_screen_pos(fence: &FenceWindow, path: &str) -> Option<(i32, i32, bool)> {
    let position = fence
        .shown
        .iter()
        .position(|index| fence.items.get(*index).is_some_and(|item| item.path == path))?;
    let item = fence.items.get(*fence.shown.get(position)?)?;
    let (x, y, _, _) = fence.item_rect(position);
    let mut rect = RECT::default();
    unsafe { GetWindowRect(fence.hwnd, &mut rect) }.ok()?;
    Some((
        rect.left + (x * fence.scale).round() as i32,
        rect.top + (y * fence.scale).round() as i32,
        item.is_dir,
    ))
}

/// 标题菜单「重命名格子」：输入框压在标题条上。
fn start_rename_title(sink: &EventSink, fence: &FenceWindow) {
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(fence.hwnd, &mut rect) }.is_err() {
        return;
    }
    let scale = fence.scale.max(0.5);
    let height = (24.0 * scale).round().max(20.0) as i32;
    let left = rect.left + (NAV_START * scale).round() as i32;
    // 右边让开三颗点，别把输入框盖到按钮上。
    let right = rect.left + ((fence.logical_w - DOTS_W - 6.0) * scale).round() as i32;
    let width = (right - left).max((150.0 * scale) as i32);
    let top = rect.top + (((HEADER_H * scale) - height as f32) / 2.0).round() as i32;
    show_rename_box(
        fence.hwnd,
        left,
        top,
        width,
        height,
        &fence.title,
        None,
        fence.dark,
        RenameTarget::Fence { id: fence.id.clone() },
        sink,
    );
}

/// 推帧内容的指纹：路径、缩放、视图、排序，以及每个条目的名字 / 大小 / 时间。
///
/// 用来跳过「内容没变」的推帧——每次刷新都重建全部 TextLayout 并重跑过滤，
/// 几千项的目录下每次耗时几十毫秒，图标还会闪一下。
pub(super) fn content_signature(frame: &Frame) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    {
        let mut mix = |value: &str| {
            for byte in value.to_lowercase().bytes() {
                hash ^= byte as u64;
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
            hash ^= 0xff;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        };
        mix(&frame.path);
        mix(&frame.title);
        for crumb in &frame.crumbs {
            mix(&crumb.name);
        }
        mix(&frame.zoom.to_string());
        mix(if frame.list { "list" } else { "grid" });
        mix(&frame.sort_key);
        mix(&frame.sort_dir.to_string());
        for item in &frame.items {
            mix(&item.path);
            mix(&item.name);
            mix(&item.size.to_string());
            mix(&item.modified.to_string());
        }
    }
    hash
}

/// 条目的「重命名」：输入框出现在菜单原来的位置。
fn start_rename_item(sink: &EventSink, fence: &FenceWindow, path: &str, is_dir: bool, x: i32, y: i32) {
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
    let lower = name.to_lowercase();
    // 和网页版 `displayName` 一致：快捷方式不显示后缀。
    let prefill = if lower.ends_with(".lnk") || lower.ends_with(".url") {
        &name[..name.len() - 4]
    } else {
        name
    };
    let scale = fence.scale.max(0.5);
    let height = (24.0 * scale).round().max(20.0) as i32;
    let width = (220.0 * scale).round().max(180.0) as i32;
    let select_to = if is_dir {
        None
    } else {
        match prefill.rsplit_once('.') {
            Some((stem, _)) if !stem.is_empty() => Some(stem.encode_utf16().count()),
            _ => None,
        }
    };
    show_rename_box(
        fence.hwnd,
        x,
        y + 4,
        width,
        height,
        prefill,
        select_to,
        fence.dark,
        RenameTarget::Item {
            id: fence.id.clone(),
            path: path.to_string(),
        },
        sink,
    );
}

/// 条目的系统右键菜单（外观、语言、扩展项都和资源管理器一致）。
///
/// 菜单里的「重命名」是 `hexbench_core` 自己插的一项（资源管理器的视图层才有改名），
/// 选中时返回路径，由调用方弹原生输入框。
fn show_item_menu(hwnd: HWND, paths: &[std::path::PathBuf], x: i32, y: i32) -> Option<String> {
    if paths.is_empty() {
        return None;
    }
    let single = paths.len() == 1;
    let result = with_menu_focus(hwnd, || {
        hexbench_core::sys::show_shell_context_menu_for(paths, x, y, hwnd.0 as isize, || {})
    });
    match result {
        // 多选时菜单里没有「重命名」这一项，这里再兜一层。
        Ok(Some("rename")) if single => Some(paths[0].to_string_lossy().into_owned()),
        Ok(_) => None,
        Err(error) => {
            log::warn!("native fence: 右键菜单失败: {error}");
            None
        }
    }
}

/// 空白处的文件夹背景菜单（新建 / 粘贴 / 属性）。
fn show_background_menu(hwnd: HWND, path: &str, x: i32, y: i32) {
    let dir = std::path::Path::new(path);
    if !dir.is_dir() {
        return;
    }
    let can_paste = hexbench_core::shell_ops::clipboard_has_pasteable();
    let result = with_menu_focus(hwnd, || {
        hexbench_core::sys::show_folder_background_menu(dir, x, y, hwnd.0 as isize, can_paste)
    });
    // 「新建」是我们自己实现的，建完直接进改名——资源管理器也是这个手感。
    let created = match &result {
        Ok(Some("paste")) => {
            if let Err(error) = hexbench_core::shell_ops::paste_into(dir) {
                log::warn!("native fence: 粘贴失败: {error}");
            }
            None
        }
        Ok(Some("new-folder")) => Some((hexbench_core::sys::create_folder(dir, "新建文件夹"), true)),
        Ok(Some("new-text")) => Some((hexbench_core::sys::create_text_file(dir, "新建文本文档"), false)),
        Ok(_) => None,
        Err(error) => {
            log::warn!("native fence: 背景菜单失败: {error}");
            None
        }
    };
    let Some((created, is_dir)) = created else {
        return;
    };
    match created {
        Ok(target) => start_rename_created(hwnd, &target, is_dir, x, y),
        Err(error) => log::warn!("native fence: 新建失败: {error}"),
    }
}

/// 新建出来的条目直接进入改名框。
fn start_rename_created(hwnd: HWND, target: &std::path::Path, is_dir: bool, x: i32, y: i32) {
    let engine = ENGINE.with(|cell| cell.get());
    let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const FenceWindow;
    if engine.is_null() || raw.is_null() {
        return;
    }
    // SAFETY: 两个指针都来自本线程的窗口数据，菜单还没返回时一直有效。
    let (fence, sink) = unsafe { (&*raw, &(*engine).sink) };
    start_rename_item(sink, fence, &target.to_string_lossy(), is_dir, x, y);
}

unsafe extern "system" fn fence_wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut FenceWindow;
    if raw.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, w, l) };
    }
    let engine = ENGINE.with(|cell| cell.get());
    if engine.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, w, l) };
    }
    match msg {
        WM_MOUSEMOVE => {
            unsafe {
                let fence = &mut *raw;
                let x = ((l.0 & 0xffff) as u16 as i16) as f32 / fence.scale;
                let y = (((l.0 >> 16) & 0xffff) as u16 as i16) as f32 / fence.scale;
                if fence.gesture.is_some() {
                    if w.0 & MK_RBUTTON != 0 {
                        fence.move_gesture(hwnd, x, y, &(*engine).gpu);
                    } else {
                        // 松开事件丢了（比如在格子外面松手）：按已经划到的位置收尾。
                        if let Some(back) = fence.finish_gesture(x).go() {
                            ((*engine).sink)(if back {
                                Event::Back { id: fence.id.clone() }
                            } else {
                                Event::Forward { id: fence.id.clone() }
                            });
                        }
                        let _ = fence.render(&(*engine).gpu);
                    }
                    return LRESULT(0);
                }
                // 框选：按住左键在空白处划过，实时更新选中。
                if fence.band.is_some() && w.0 & MK_LBUTTON != 0 {
                    let top = HEADER_H + fence.head_row_h();
                    let (width, height) = (fence.logical_w, fence.logical_h);
                    if let Some(band) = &mut fence.band {
                        band.x1 = x.clamp(0.0, width);
                        band.y1 = y.clamp(top, height);
                    }
                    fence.select_band();
                    let _ = fence.render(&(*engine).gpu);
                    return LRESULT(0);
                }
                // 在窗口外松手拿不到 WM_LBUTTONUP：按键状态自己清。
                if w.0 & MK_LBUTTON == 0 {
                    fence.file_drag = None;
                    if fence.band.take().is_some() || fence.collapse.take().is_some() {
                        let _ = ReleaseCapture();
                        let _ = fence.render(&(*engine).gpu);
                    }
                }
                if let Some(pending) = fence.file_drag.take() {
                    let mut now = POINT::default();
                    let moved = GetCursorPos(&mut now).is_ok()
                        && (now.x - pending.origin.x).abs() + (now.y - pending.origin.y).abs()
                            >= FILE_DRAG_START;
                    if !moved {
                        // 还没拖起来：继续按着，等下一次移动。
                        fence.file_drag = Some(pending);
                    } else {
                        let paths: Vec<std::path::PathBuf> =
                            pending.paths.iter().map(std::path::PathBuf::from).collect();
                        // 真拖起来了：多选「松手收窄成一项」不再生效。
                        fence.collapse = None;
                        // DoDragDrop 要和自己窗口同一条线程的鼠标捕获：这里是渲染线程，
                        // 落点（自己的格子 / 别的程序）都由 OLE 处理。
                        SetCapture(hwnd);
                        match hexbench_core::sys::start_file_drag(&paths) {
                            Ok(effect) => log::info!("native fence: 拖出 effect={effect}"),
                            Err(error) => log::warn!("native fence: 拖出失败: {error}"),
                        }
                        let fence = &mut *raw;
                        fence.hover = None;
                        let _ = fence.render(&(*engine).gpu);
                    }
                } else {
                    if !fence.tracking_leave {
                        let mut track = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut track);
                        fence.tracking_leave = true;
                    }
                    let hot = if y < HEADER_H { fence.nav_at(x) } else { None };
                    let next = if y < HEADER_H { None } else { fence.tile_at(x, y) };
                    let action = fence.head_action_at(x, y);
                    let head = if y >= HEADER_H && y < HEADER_H + fence.head_row_h() {
                        fence.head_key_at(x)
                    } else {
                        None
                    };
                    if hot != fence.nav_hot
                        || next != fence.hover
                        || action != fence.hot_action
                        || head != fence.head_hot
                    {
                        fence.nav_hot = hot;
                        fence.hover = next;
                        fence.hot_action = action;
                        fence.head_hot = head;
                        let _ = fence.render(&(*engine).gpu);
                    }
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            unsafe {
                let fence = &mut *raw;
                fence.tracking_leave = false;
                let hot = fence.nav_hot.take().is_some();
                let action = fence.hot_action.take().is_some();
                let head = fence.head_hot.take().is_some();
                if fence.hover.take().is_some() || hot || action || head {
                    let _ = fence.render(&(*engine).gpu);
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            unsafe {
                let fence = &mut *raw;
                let key = w.0 as u16;
                if fence.keyboard && key == VK_F2.0 {
                    let picked = fence.picked_paths();
                    if let Some(path) = picked.first().cloned() {
                        if let Some((x, y, is_dir)) = item_screen_pos(fence, &path) {
                            start_rename_item(&(*engine).sink, fence, &path, is_dir, x, y);
                        }
                    }
                    return LRESULT(0);
                }
                if fence.keyboard && key == VK_DELETE.0 {
                    let picked = fence.picked_paths();
                    if !picked.is_empty() {
                        // 删了什么进日志：事后要查「文件怎么没了」只能靠它。
                        log::info!("fence: delete {} item(s): {:?}", picked.len(), picked);
                        // 先在界面上摘掉再真删：回收站那一趟要几百毫秒，等它刷新回来
                        // 用户会觉得「按了没反应」。删失败的话下一次刷新会把它们带回来。
                        fence.items.retain(|item| !picked.contains(&item.path));
                        fence.picked.clear();
                        fence.apply_filter();
                        let count = picked.len();
                        fence.show_toast(
                            &(*engine).gpu,
                            if count == 1 {
                                "已移到回收站".to_string()
                            } else {
                                format!("已把 {count} 项移到回收站")
                            },
                        );
                        let _ = fence.render(&(*engine).gpu);
                        let paths: Vec<std::path::PathBuf> =
                            picked.iter().map(std::path::PathBuf::from).collect();
                        // 真正的删除走 Shell（进回收站），放后台线程，别占渲染线程。
                        let sink = Arc::clone(&(*engine).sink);
                        let id = fence.id.clone();
                        thread::spawn(move || {
                            if let Err(error) = hexbench_core::shell_ops::trash(&paths) {
                                log::warn!("fence: delete failed: {error}");
                            }
                            sink(Event::Refresh { id });
                        });
                    }
                    return LRESULT(0);
                }
                if fence.keyboard && key == VK_ESCAPE.0 {
                    fence.picked.clear();
                    fence.anchor = None;
                    end_keyboard(hwnd, fence);
                    let _ = fence.render(&(*engine).gpu);
                    return LRESULT(0);
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, w, l) }
        }
        WM_KILLFOCUS => {
            unsafe {
                let fence = &mut *raw;
                end_keyboard(hwnd, fence);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            unsafe {
                let fence = &mut *raw;
                let x = ((l.0 & 0xffff) as u16 as i16) as f32 / fence.scale;
                let y = ((((l.0 >> 16) & 0xffff) as u16 as i16) as f32) / fence.scale;
                // 先认边角：拉边缩放不弹菜单、不动标题。锁定位置时边角不响应。
                if !fence.locked {
                    if let Some(edge) = fence.edge_at(x, y) {
                        ((*engine).sink)(Event::BeginResize {
                            id: fence.id.clone(),
                            hwnd: hwnd.0 as isize,
                            edge: edge.to_string(),
                            scale: fence.scale,
                        });
                        SetCapture(hwnd);
                        return LRESULT(0);
                    }
                }
                if y < HEADER_H {
                    // 右侧三颗点是「更多」菜单，其余标题区起拖。
                    if x >= fence.dots_left() {
                        // 松手再弹：在 WM_LBUTTONDOWN 里弹菜单时左键还按着，
                        // 菜单的模态循环会把之后的鼠标输入当成同一次拖拽，点不动。
                        fence.dots_down = true;
                        fence.hover = None;
                        let _ = fence.render(&(*engine).gpu);
                        return LRESULT(0);
                    }
                    // 视图按钮：点一下在图标网格和列表之间切换。
                    if x >= fence.view_left() && x < fence.dots_left() - 6.0 {
                        ((*engine).sink)(Event::View {
                            id: fence.id.clone(),
                            view: if fence.list { "grid" } else { "list" }.to_string(),
                        });
                        fence.hover = None;
                        let _ = fence.render(&(*engine).gpu);
                        return LRESULT(0);
                    }
                    // 搜索按钮：弹出一个贴着标题条的输入框，边打边筛。
                    if x >= fence.search_left() && x < fence.view_left() - 6.0 {
                        open_search(hwnd, fence);
                        return LRESULT(0);
                    }
                    // 进了子目录：左边的「‹」回上一层，面包屑的每一段都能跳。
                    if !fence.crumbs.is_empty() {
                        let target = if x < BACK_W {
                            Some(fence.back_path())
                        } else {
                            fence
                                .nav_at(x)
                                .and_then(|index| fence.nav.get(index).map(|seg| seg.path.clone()))
                        };
                        if let Some(path) = target {
                            ((*engine).sink)(Event::Navigate {
                                id: fence.id.clone(),
                                path,
                            });
                            return LRESULT(0);
                        }
                    }
                    // 吸附、参考线、落盘都在后端那套循环里。锁定时标题条不能拖，
                    // 但双击卷起、面包屑和「更多」菜单照常可用。
                    if !fence.locked {
                        ((*engine).sink)(Event::BeginMove {
                            id: fence.id.clone(),
                            hwnd: hwnd.0 as isize,
                            scale: fence.scale,
                        });
                    }
                    fence.hover = None;
                    let _ = fence.render(&(*engine).gpu);
                } else {
                    // 列表顶部的列名：点一下按这一列排序（再点一次反方向）。
                    if y < HEADER_H + fence.head_row_h() {
                        if let Some(key) = fence.head_key_at(x) {
                            ((*engine).sink)(Event::Sort {
                                id: fence.id.clone(),
                                key: key.to_string(),
                            });
                            return LRESULT(0);
                        }
                    }
                    let ctrl = w.0 & MK_CONTROL as usize != 0;
                    let shift = w.0 & MK_SHIFT != 0;
                    let next = fence.tile_at(x, y);
                    match next.and_then(|position| {
                        fence
                            .shown_item(position)
                            .map(|item| (position, item.path.clone()))
                    }) {
                        Some((_, path)) => {
                            if shift {
                                fence.select_through(path.clone());
                            } else if ctrl {
                                fence.toggle_pick(path.clone());
                            } else if !fence.is_picked(&path) {
                                fence.select_only(path.clone());
                            } else if fence.picked.len() > 1 {
                                // 按在已选中的一组上：先不缩成一格，拖起来带走整组；
                                // 只是点一下才在松手时收窄。
                                fence.collapse = Some(path.clone());
                            }
                            // 按在条目上：拖出一段距离就发起文件拖拽（拖出格子 / 拖进子文件夹）。
                            let paths = if fence.picked.len() > 1 && fence.is_picked(&path) {
                                fence.picked_paths()
                            } else {
                                vec![path]
                            };
                            let mut origin = POINT::default();
                            if GetCursorPos(&mut origin).is_ok() {
                                fence.file_drag = Some(FileDrag { paths, origin });
                            }
                            // 点中条目：格子接过键盘（F2 / Delete / Esc）。
                            begin_keyboard(hwnd, fence);
                            let _ = fence.render(&(*engine).gpu);
                        }
                        None => {
                            // 空白处：清掉选中（按住 Ctrl 时保留），开始框选。
                            if !ctrl && !shift {
                                fence.picked.clear();
                                fence.anchor = None;
                            }
                            fence.hover = None;
                            fence.collapse = None;
                            fence.band = Some(Band {
                                x0: x,
                                y0: y,
                                x1: x,
                                y1: y,
                                base: fence.picked.clone(),
                            });
                            SetCapture(hwnd);
                            let _ = fence.render(&(*engine).gpu);
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            unsafe {
                let fence = &mut *raw;
                let x = ((l.0 & 0xffff) as u16 as i16) as f32 / fence.scale;
                let y = ((((l.0 >> 16) & 0xffff) as u16 as i16) as f32) / fence.scale;
                if y < HEADER_H {
                    // 双击标题条卷起 / 展开；三个按钮和面包屑除外。
                    let on_crumb = !fence.crumbs.is_empty() && (x < BACK_W || fence.nav_at(x).is_some());
                    if x < fence.search_left() - 4.0 && !on_crumb {
                        ((*engine).sink)(Event::Rolled {
                            id: fence.id.clone(),
                            rolled: !fence.rolled,
                        });
                    }
                } else if let Some(position) = fence.tile_at(x, y) {
                    if let Some(item) = fence.shown_item(position) {
                        if item.is_dir {
                            // 和网页版一致：文件夹在格子里进去，文件才交给系统打开。
                            ((*engine).sink)(Event::Navigate {
                                id: fence.id.clone(),
                                path: item.path.clone(),
                            });
                        } else {
                            open_item(&item.path);
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_FENCE_WHEEL => {
            unsafe {
                let fence = &mut *raw;
                let notch = w.0 as i32 as f32;
                if fence.max_scroll() > 0.0 {
                    fence.set_scroll(fence.scroll - notch / 120.0 * 100.0);
                    fence.hover = None;
                    let _ = fence.render(&(*engine).gpu);
                }
            }
            LRESULT(0)
        }
        WM_FENCE_DRAG => {
            unsafe {
                let fence = &mut *raw;
                let packed = l.0;
                let next = if packed < 0 {
                    None
                } else {
                    let x = ((packed & 0xffff) as u16 as i16) as f32 / fence.scale;
                    let y = ((((packed >> 16) & 0xffff) as u16 as i16) as f32) / fence.scale;
                    fence.tile_at(x, y)
                };
                if next != fence.hover {
                    fence.hover = next;
                    let _ = fence.render(&(*engine).gpu);
                }
            }
            LRESULT(0)
        }
        WM_FENCE_MENU => {
            unsafe {
                let fence = &mut *raw;
                let cursor = cursor_screen();
                let command = show_fence_menu(hwnd, fence, cursor.x, cursor.y);
                match command {
                    MENU_RENAME => start_rename_title(&(*engine).sink, fence),
                    MENU_OPEN => open_item(&fence.path),
                    MENU_CHANGE_FOLDER => ((*engine).sink)(Event::ChangeFolder { id: fence.id.clone() }),
                    MENU_RUN_RULES => ((*engine).sink)(Event::RunRules { id: fence.id.clone() }),
                    MENU_SORT_NAME => ((*engine).sink)(Event::Sort {
                        id: fence.id.clone(),
                        key: "name".to_string(),
                    }),
                    MENU_LOCK => ((*engine).sink)(Event::Lock {
                        id: fence.id.clone(),
                        locked: !fence.locked,
                    }),
                    MENU_SORT_MODIFIED => ((*engine).sink)(Event::Sort {
                        id: fence.id.clone(),
                        key: "modified".to_string(),
                    }),
                    MENU_SORT_SIZE => ((*engine).sink)(Event::Sort {
                        id: fence.id.clone(),
                        key: "size".to_string(),
                    }),
                    MENU_SORT_TYPE => ((*engine).sink)(Event::Sort {
                        id: fence.id.clone(),
                        key: "type".to_string(),
                    }),
                    MENU_HIDE => ((*engine).sink)(Event::Hide { id: fence.id.clone() }),
                    MENU_DELETE => {
                        // 和设置页一样先确认：右键菜单里「隐藏」和「删除」挨着，
                        // 点错就把格子删了。文件不动，只删这个格子。
                        let text = if fence.is_bucket {
                            "删除这个收纳盒？\n收纳目录里的文件不会被删除。"
                        } else {
                            "删除这个格子？\n绑定的文件夹和文件不会被删除。"
                        };
                        if confirm_delete(hwnd, text) {
                            ((*engine).sink)(Event::Delete { id: fence.id.clone() });
                        }
                    }
                    _ => {}
                }
                // 菜单开着时收不到 WM_MOUSEMOVE，关掉后按当前位置重算悬停。
                let mut now = POINT::default();
                let mut rect = RECT::default();
                if GetCursorPos(&mut now).is_ok() && GetWindowRect(hwnd, &mut rect).is_ok() {
                    let x = (now.x - rect.left) as f32 / fence.scale;
                    let y = (now.y - rect.top) as f32 / fence.scale;
                    fence.hover = fence.tile_at(x, y);
                    fence.nav_hot = if y < HEADER_H { fence.nav_at(x) } else { None };
                    fence.hot_action = fence.head_action_at(x, y);
                    fence.head_hot = if y >= HEADER_H && y < HEADER_H + fence.head_row_h() {
                        fence.head_key_at(x)
                    } else {
                        None
                    };
                }
                let _ = fence.render(&(*engine).gpu);
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            unsafe {
                let fence = &mut *raw;
                let x = ((l.0 & 0xffff) as u16 as i16) as f32 / fence.scale;
                let y = ((((l.0 >> 16) & 0xffff) as u16 as i16) as f32) / fence.scale;
                // 只记起点，不拦菜单：没划动时右键照常弹。
                fence.gesture = if fence.gestures.enabled && !fence.rolled && y >= HEADER_H {
                    Some(Gesture {
                        start_x: x,
                        start_y: y,
                        last_x: x,
                        last_y: y,
                        recognized: false,
                        back: false,
                        points: Vec::new(),
                        captured: false,
                    })
                } else {
                    None
                };
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            unsafe {
                let fence = &mut *raw;
                if let Some(gesture) = fence.gesture.take() {
                    if gesture.recognized {
                        let _ = fence.render(&(*engine).gpu);
                    }
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            unsafe {
                let fence = &mut *raw;
                let x = ((l.0 & 0xffff) as u16 as i16) as f32 / fence.scale;
                let y = ((((l.0 >> 16) & 0xffff) as u16 as i16) as f32) / fence.scale;
                // 划过的右键是手势：这次不弹菜单。
                match fence.finish_gesture(x) {
                    GestureEnd::NotAGesture => {}
                    GestureEnd::Swallowed => {
                        let _ = fence.render(&(*engine).gpu);
                        return LRESULT(0);
                    }
                    GestureEnd::Go(back) => {
                        let _ = fence.render(&(*engine).gpu);
                        ((*engine).sink)(if back {
                            Event::Back { id: fence.id.clone() }
                        } else {
                            Event::Forward { id: fence.id.clone() }
                        });
                        return LRESULT(0);
                    }
                }
                // 标题条上不弹菜单（和网页版一致）；空白处弹文件夹背景菜单。
                if y >= HEADER_H && !fence.rolled {
                    let cursor = cursor_screen();
                    // 列表顶部的列名右键不弹文件菜单。
                    if y < HEADER_H + fence.head_row_h() {
                        return LRESULT(0);
                    }
                    let target = fence.tile_at(x, y).and_then(|position| {
                        fence
                            .shown_item(position)
                            .map(|item| (item.path.clone(), item.is_dir))
                    });
                    // 右键没点在选中的东西上：先把它选上；点在选中的一组上就
                    // 对整组操作。
                    if let Some((path, _)) = &target {
                        if !fence.is_picked(path) {
                            fence.select_only(path.clone());
                            let _ = fence.render(&(*engine).gpu);
                        }
                    }
                    // 菜单必须在窗口自己的线程上弹：TrackPopupMenuEx 要求调用
                    // 线程掌握鼠标捕获，换一条线程会立刻返回 0。菜单自己会跑
                    // 模态消息循环，滚轮钩子照常被回调，只是这一格暂时不重绘。
                    if let Some((path, is_dir)) = target {
                        let mut paths = fence.picked_paths();
                        if paths.is_empty() {
                            paths.push(path);
                        }
                        let files: Vec<std::path::PathBuf> =
                            paths.iter().map(std::path::PathBuf::from).collect();
                        if let Some(rename) = show_item_menu(hwnd, &files, cursor.x, cursor.y) {
                            start_rename_item(&(*engine).sink, fence, &rename, is_dir, cursor.x, cursor.y);
                        }
                    } else if !fence.path.is_empty() {
                        show_background_menu(hwnd, &fence.path, cursor.x, cursor.y);
                    }
                    // 菜单里可能新建 / 粘贴 / 删除了东西：先要一格新数据，
                    // 再在稍后补几次——新建文件夹是先建后改名的异步操作。
                    ((*engine).sink)(Event::Refresh { id: fence.id.clone() });
                    let sink = Arc::clone(&(*engine).sink);
                    let id = fence.id.clone();
                    thread::spawn(move || {
                        for delay in [300u64, 900] {
                            thread::sleep(std::time::Duration::from_millis(delay));
                            sink(Event::Refresh { id: id.clone() });
                        }
                    });
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            unsafe {
                let fence = &mut *raw;
                if std::mem::take(&mut fence.dots_down) {
                    let x = ((l.0 & 0xffff) as u16 as i16) as f32 / fence.scale;
                    let y = (((l.0 >> 16) & 0xffff) as u16 as i16) as f32 / fence.scale;
                    if y < HEADER_H && x >= fence.logical_w - DOTS_W {
                        let _ = PostMessageW(Some(hwnd), WM_FENCE_MENU, WPARAM(0), LPARAM(0));
                    }
                    return LRESULT(0);
                }
                if fence.band.take().is_some() {
                    let _ = ReleaseCapture();
                    let _ = fence.render(&(*engine).gpu);
                    return LRESULT(0);
                }
                // 按在已选中的一组上只是点了一下：收窄成这一项（和资源管理器一样）。
                if let Some(path) = fence.collapse.take() {
                    if fence.picked.len() > 1 {
                        fence.select_only(path);
                        let _ = fence.render(&(*engine).gpu);
                    }
                }
                // 按着没拖起来的单击到此结束；真拖起来的已经交给主线程了。
                fence.file_drag = None;
                let _ = ReleaseCapture();
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            unsafe {
                let fence = &*raw;
                if (l.0 & 0xffff) as u32 == HTCLIENT {
                    let mut pt = POINT::default();
                    if GetCursorPos(&mut pt).is_ok() && ScreenToClient(hwnd, &mut pt).as_bool() {
                        let x = pt.x as f32 / fence.scale;
                        let y = pt.y as f32 / fence.scale;
                        if let Some(edge) = fence.edge_at(x, y) {
                            let name = match edge {
                                "n" | "s" => IDC_SIZENS,
                                "e" | "w" => IDC_SIZEWE,
                                "nw" | "se" => IDC_SIZENWSE,
                                _ => IDC_SIZENESW,
                            };
                            if let Ok(cursor) = LoadCursorW(None, name) {
                                SetCursor(Some(cursor));
                            }
                            return LRESULT(1);
                        }
                        // 标题条上的按钮和列表列名都能点：手型光标。
                        let clickable = fence.head_action_at(x, y).is_some()
                            || (y >= HEADER_H
                                && y < HEADER_H + fence.head_row_h()
                                && fence.head_key_at(x).is_some());
                        if clickable {
                            if let Ok(cursor) = LoadCursorW(None, IDC_HAND) {
                                SetCursor(Some(cursor));
                            }
                            return LRESULT(1);
                        }
                    }
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, w, l) }
        }
        WM_SIZE => {
            // 后端那套移动 / 缩放循环直接 SetWindowPos；surface 跟着新尺寸重建。
            unsafe {
                let fence = &mut *raw;
                let px_w = (l.0 & 0xffff) as u32;
                let px_h = ((l.0 >> 16) & 0xffff) as u32;
                if px_w == 0 || px_h == 0 {
                    return LRESULT(0);
                }
                if px_w == fence.px_w && px_h == fence.px_h {
                    return LRESULT(0);
                }
                fence.px_w = px_w;
                fence.px_h = px_h;
                fence.logical_w = px_w as f32 / fence.scale;
                fence.logical_h = px_h as f32 / fence.scale;
                if fence.recreate_surface(&(*engine).gpu).is_ok() {
                    let _ = fence.render(&(*engine).gpu);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            unsafe {
                let fence = &mut *raw;
                let notch = (((w.0 >> 16) & 0xffff) as u16 as i16) as f32;
                let max = fence.max_scroll();
                if max > 0.0 {
                    fence.set_scroll(fence.scroll - notch / 120.0 * 100.0);
                    fence.hover = None;
                    let _ = fence.render(&(*engine).gpu);
                }
            }
            LRESULT(0)
        }
        WM_TIMER if w.0 == TIMER_TOAST => {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_TOAST);
                let fence = &mut *raw;
                if fence.toast.take().is_some() {
                    let _ = fence.render(&(*engine).gpu);
                }
            }
            LRESULT(0)
        }
        WM_TIMER if w.0 == TIMER_FIRST_FRAME => {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_FIRST_FRAME);
                let _ = (*raw).render(&(*engine).gpu);
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            unsafe {
                let suggested = l.0 as *const RECT;
                if !suggested.is_null() {
                    let rect = *suggested;
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                let fence = &mut *raw;
                let dpi = ((w.0 >> 16) & 0xffff) as f32;
                fence.scale = if dpi > 0.0 { dpi / 96.0 } else { fence.scale };
                let mut client = RECT::default();
                let _ = GetClientRect(hwnd, &mut client);
                fence.px_w = (client.right - client.left).max(1) as u32;
                fence.px_h = (client.bottom - client.top).max(1) as u32;
                fence.logical_w = fence.px_w as f32 / fence.scale;
                fence.logical_h = fence.px_h as f32 / fence.scale;
                let _ = fence.recreate_surface(&(*engine).gpu);
                let _ = fence.render(&(*engine).gpu);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            unsafe {
                let _ = ValidateRect(Some(hwnd), None);
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_NCDESTROY => {
            unsafe {
                let was = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                if was != 0 {
                    let mut fence = Box::from_raw(was as *mut FenceWindow);
                    // 搜索框是这一格的子弹层，格子没了它也得跟着走。
                    if let Some(popup) = fence.search_popup.take() {
                        let _ = DestroyWindow(popup);
                    }
                    let id = fence.id.clone();
                    drop(fence);
                    let engine = &mut *engine;
                    engine.windows.retain(|entry| entry.id != id);
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, w, l) }
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}

/// 只认「光标正好压在我们的格子上」的滚轮，吃掉这一条消息避免前台窗口跟着滚；
/// 其余一概放行。钩子回调要快，这里只改滚动位置 + 画一帧。
pub(super) unsafe extern "system" fn mouse_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code >= 0 && w.0 as u32 == WM_MOUSEWHEEL {
        let engine = ENGINE.with(|cell| cell.get());
        if !engine.is_null() {
            let info = unsafe { &*(l.0 as *const MSLLHOOKSTRUCT) };
            let hwnd = unsafe { WindowFromPoint(info.pt) };
            if !hwnd.is_invalid() {
                let engine = unsafe { &*engine };
                if let Some(entry) = engine.windows.iter().find(|entry| entry.hwnd == hwnd) {
                    let fence = unsafe { &*entry.ptr };
                    // 钩子回调要尽快返回：这里只投递「滚了几格」，滚动和绘制交给
                    // 窗口过程。在低级钩子里直接渲染会拖住系统的鼠标输入，
                    // 超过 LowLevelHooksTimeout 后滚轮会时灵时不灵；而且它会和
                    // 窗口过程栈上的 `&mut FenceWindow` 重叠成别名。
                    if fence.max_scroll() > 0.0 {
                        let notch = (((info.mouseData >> 16) & 0xffff) as u16 as i16) as i32;
                        let _ = unsafe {
                            PostMessageW(
                                Some(fence.hwnd),
                                WM_FENCE_WHEEL,
                                WPARAM(notch as isize as usize),
                                LPARAM(0),
                            )
                        };
                        return LRESULT(1);
                    }
                }
            }
        }
    }
    unsafe { CallNextHookEx(None, code, w, l) }
}

unsafe extern "system" fn notify_wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

/// 唤醒窗口的过程：不做事，唤醒本身由渲染线程的外层循环处理。
unsafe extern "system" fn wake_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

pub(super) fn register_classes() -> Result<()> {
    unsafe {
        let module = GetModuleHandleW(None)?;
        let classes: [(
            PCWSTR,
            unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
            bool,
        ); 5] = [
            (w!("HexBenchNativeFence"), fence_wndproc, true),
            (w!("HexBenchNativeFenceNotify"), notify_wndproc, false),
            // 改名弹层：带边框的小窗口 + 系统 EDIT，输入法由控件自己处理。
            (w!("HexBenchNativeFenceRename"), rename_wndproc, false),
            // 标题条搜索框：同一个做法，只是边打边筛。
            (w!("HexBenchNativeFenceSearch"), search_wndproc, false),
            // 只用来「拍一下」渲染线程的隐藏窗口（见 render_thread 里的说明）。
            (w!("HexBenchNativeFenceWake"), wake_wndproc, false),
        ];
        for (name, proc_, double_click) in classes {
            let mut class: WNDCLASSW = std::mem::zeroed();
            class.lpfnWndProc = Some(proc_);
            // 只有格子窗口要双击消息（CS_DBLCLKS），通知窗口不需要。
            if double_click {
                class.style = CS_DBLCLKS;
            }
            class.hInstance = HINSTANCE(module.0);
            class.lpszClassName = name;
            class.hCursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
            if RegisterClassW(&class) == 0 {
                let error = windows::core::Error::from_win32();
                // 窗口类在进程里只注册一次。设置里关掉 Beta 再打开时渲染线程
                // 会重启，类还留在进程里，第二次注册必然报「类已存在」——这
                // 不是错误，直接用现成的那个类。
                if error.code().0 as u32 != 0x8007_0582 {
                    return Err(error);
                }
            }
        }
    }
    Ok(())
}
