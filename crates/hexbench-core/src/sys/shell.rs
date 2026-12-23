use super::*;

// ---------------------------------------------------------------------------
// 原生右键菜单：把 Shell 自己那套菜单弹出来
// ---------------------------------------------------------------------------

const CMF_NORMAL: u32 = 0x0000_0000;
const TPM_RETURNCMD: u32 = 0x0100;
const TPM_RIGHTBUTTON: u32 = 0x0002;
pub(super) const SW_SHOWNORMAL: i32 = 1;

/// `IShellFolder` 只用前 11 个槽，`GetUIObjectOf` 是第 11 个（下标 10）。
#[repr(C)]
struct ShellFolderVtbl {
    query_interface: usize,
    add_ref: usize,
    release: usize,
    parse_display_name: usize,
    enum_objects: usize,
    bind_to_object: usize,
    bind_to_storage: usize,
    compare_ids: usize,
    create_view_object: usize,
    get_attributes_of: usize,
    // 参数顺序跟声明一致：hwnd, cidl, apidl, riid, rgfReserved, ppv
    get_ui_object_of: unsafe extern "system" fn(
        *mut c_void,
        HWND,
        u32,
        *mut *const ITEMIDLIST,
        *const GUID,
        *mut u32,
        *mut *mut c_void,
    ) -> i32,
}

/// `IContextMenu`
#[repr(C)]
struct ContextMenuVtbl {
    query_interface: usize,
    add_ref: usize,
    release: usize,
    query_context_menu: unsafe extern "system" fn(*mut c_void, HMENU, u32, u32, u32, u32) -> i32,
    invoke_command: unsafe extern "system" fn(*mut c_void, *const CMINVOKECOMMANDINFO) -> i32,
    get_command_string: usize,
}

const IID_ICONTEXTMENU: GUID = GUID::from_u128(0x0002_14E4_0000_0000_C000_0000_0000_0046);
const IID_ICONTEXTMENU2: GUID = GUID::from_u128(0x0002_14F4_0000_0000_C000_0000_0000_0046);
const IID_ICONTEXTMENU3: GUID = GUID::from_u128(0x0002_14F5_0000_0000_C000_0000_0000_0046);

/// `IContextMenu2` / `IContextMenu3`：在 `IContextMenu` 后面接着两个槽。
#[repr(C)]
struct ContextMenu2Vtbl {
    query_interface: usize,
    add_ref: usize,
    release: usize,
    query_context_menu: usize,
    invoke_command: usize,
    get_command_string: usize,
    handle_menu_msg: unsafe extern "system" fn(*mut c_void, u32, usize, isize) -> i32,
    handle_menu_msg2: unsafe extern "system" fn(*mut c_void, u32, usize, isize, *mut isize) -> i32,
}

/// 弹菜单时用的宿主窗口数据：菜单对象自己，用来现场填懒加载的子菜单。
struct MenuHost {
    /// `IContextMenu3`，优先用这个（能带回 LRESULT）。
    menu3: *mut c_void,
    /// 老实现只支持 `IContextMenu2`。
    menu2: *mut c_void,
}

/// 菜单宿主窗口的消息循环。
///
/// 「打开方式」「发送到」「新建」这些子菜单是**懒加载**的：`QueryContextMenu`
/// 只放一个空壳，真正的条目要等子菜单展开时，由 Shell 把
/// `WM_INITMENUPOPUP` / `WM_DRAWITEM` / `WM_MEASUREITEM` / `WM_MENUCHAR`
/// 发给菜单的宿主窗口，再转给 `IContextMenu2/3` 现场生成。
unsafe extern "system" fn menu_host_proc(hwnd: HWND, message: u32, wparam: usize, lparam: isize) -> isize {
    if matches!(
        message,
        WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR
    ) {
        unsafe {
            let host = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const MenuHost;
            if !host.is_null() {
                let host = &*host;
                if !host.menu3.is_null() {
                    let vtbl = *(host.menu3 as *mut *const ContextMenu2Vtbl);
                    let mut result: isize = 0;
                    let hr = ((*vtbl).handle_menu_msg2)(host.menu3, message, wparam, lparam, &mut result);
                    // E_NOTIMPL 之类的失败才往下退，不是「没处理」。
                    if hr >= 0 {
                        return result;
                    }
                }
                if !host.menu2.is_null() {
                    let vtbl = *(host.menu2 as *mut *const ContextMenu2Vtbl);
                    let hr = ((*vtbl).handle_menu_msg)(host.menu2, message, wparam, lparam);
                    if hr >= 0 {
                        return 0;
                    }
                }
            }
        }
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

/// 弹出菜单，返回选中的命令 id。
///
/// 菜单交给一个临时创建的隐藏窗口持有，由它把菜单消息转给 `IContextMenu2/3`。
/// 以前宿主直接是面板 / 格子窗口，那两个窗口不认识这些消息，
/// 「打开方式」里就只有 Shell 预置的一项（再点一次才弹选择对话框），
/// 「发送到」也是空的。
fn track_popup_menu(menu_object: *mut c_void, popup: HMENU, x: i32, y: i32, owner: HWND) -> u32 {
    // SAFETY: 菜单对象由调用方保证有效；隐藏窗口只活到菜单关掉为止。
    unsafe {
        let menu_vtbl = *(menu_object as *mut *const ContextMenuVtbl);
        let query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32 =
            std::mem::transmute((*menu_vtbl).query_interface);
        let mut menu3: *mut c_void = std::ptr::null_mut();
        let mut menu2: *mut c_void = std::ptr::null_mut();
        if query_interface(menu_object, &IID_ICONTEXTMENU3, &mut menu3) < 0 {
            menu3 = std::ptr::null_mut();
        }
        if query_interface(menu_object, &IID_ICONTEXTMENU2, &mut menu2) < 0 {
            menu2 = std::ptr::null_mut();
        }
        if menu2.is_null() && menu3.is_null() {
            // 老式菜单对象：照旧直接弹，行为不会比现在更差。
            return TrackPopupMenuEx(
                popup,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                x,
                y,
                owner,
                std::ptr::null(),
            ) as u32;
        }

        let class_name = windows_sys::core::w!("HexBenchMenuHost");
        // 窗口类只需要注册一次；重复注册会返回 0 并留下 ERROR_CLASS_ALREADY_EXISTS。
        static REGISTER: std::sync::Once = std::sync::Once::new();
        REGISTER.call_once(|| {
            let class = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(menu_host_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: GetModuleHandleW(std::ptr::null()),
                hIcon: std::ptr::null_mut(),
                hCursor: std::ptr::null_mut(),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class_name,
            };
            RegisterClassW(&class);
        });
        let host_window = CreateWindowExW(
            0,
            class_name,
            class_name,
            WS_POPUP,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        );
        if host_window.is_null() {
            let id = TrackPopupMenuEx(
                popup,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                x,
                y,
                owner,
                std::ptr::null(),
            );
            if !menu3.is_null() {
                release_object(menu3);
            }
            if !menu2.is_null() {
                release_object(menu2);
            }
            return id as u32;
        }

        // 宿主只活到菜单关掉为止；指针在 TrackPopupMenuEx 期间一直有效。
        let host = MenuHost { menu3, menu2 };
        SetWindowLongPtrW(host_window, GWLP_USERDATA, &host as *const MenuHost as isize);
        let id = TrackPopupMenuEx(
            popup,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            x,
            y,
            host_window,
            std::ptr::null(),
        );
        SetWindowLongPtrW(host_window, GWLP_USERDATA, 0);
        DestroyWindow(host_window);
        if !menu3.is_null() {
            release_object(menu3);
        }
        if !menu2.is_null() {
            release_object(menu2);
        }
        id as u32
    }
}

/// 在某个位置弹出文件的「资源管理器右键菜单」。
///
/// 菜单本身由 Shell 绘制，所以外观、语言、已安装的扩展（7-Zip、Git 之类）都和
/// 资源管理器一致。重命名 / 删除不是文件菜单里的项（那是视图层的命令），所以
/// 这里在系统菜单后面补两项自己实现的，返回给调用方去处理。
///
/// `owner` 用作菜单的宿主窗口；传 0 时用当前前台窗口。
pub fn show_shell_context_menu(
    path: &std::path::Path,
    x: i32,
    y: i32,
    owner: isize,
    before_invoke: impl FnOnce(),
) -> Result<Option<&'static str>, String> {
    show_shell_context_menu_for(&[path.to_path_buf()], x, y, owner, before_invoke)
}

/// 多选版：同一目录下的若干文件 / 文件夹共用一个系统菜单（剪切、复制、删除
/// 一次作用到整组）。不在同一目录的路径会被跳过——格子里的条目本来同属一层。
pub fn show_shell_context_menu_for(
    paths: &[std::path::PathBuf],
    x: i32,
    y: i32,
    owner: isize,
    before_invoke: impl FnOnce(),
) -> Result<Option<&'static str>, String> {
    /// 自己加的菜单项用高位 id，和 Shell 的 1..0x7FFF 区分开。
    const CMD_RENAME: u32 = 0x8000;

    use std::os::windows::ffi::OsStrExt;
    let Some(first) = paths.first() else {
        return Ok(None);
    };
    // 只有同一个目录里的条目才能塞进一份菜单。
    let parent = first.parent().map(|dir| dir.to_string_lossy().to_lowercase());
    let group: Vec<&std::path::PathBuf> = paths
        .iter()
        .filter(|path| path.parent().map(|dir| dir.to_string_lossy().to_lowercase()) == parent)
        .collect();
    let mut choice = None;
    // SAFETY: PIDL / IShellFolder / IContextMenu 都在本函数内释放；菜单句柄同理。
    unsafe {
        let _ = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let mut folder: *mut c_void = std::ptr::null_mut();
        // 绝对 pidl 要自己释放；`children` 指向它们内部，所以得等菜单对象
        // 建好之后才能一起放掉。
        let mut parsed: Vec<*mut ITEMIDLIST> = Vec::with_capacity(group.len());
        let mut children: Vec<*const ITEMIDLIST> = Vec::with_capacity(group.len());
        for path in &group {
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
            let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
            let mut attributes: u32 = 0;
            let hr = SHParseDisplayName(wide.as_ptr(), std::ptr::null_mut(), &mut pidl, 0, &mut attributes);
            if hr < 0 || pidl.is_null() {
                log::warn!("context menu: 解析路径失败 0x{hr:08x}: {}", path.display());
                continue;
            }
            parsed.push(pidl);
            let mut parent_folder: *mut c_void = std::ptr::null_mut();
            let mut child: *mut ITEMIDLIST = std::ptr::null_mut();
            let hr = SHBindToParent(pidl, &IID_ISHELLFOLDER, &mut parent_folder, &mut child);
            if hr < 0 {
                log::warn!("context menu: SHBindToParent 0x{hr:08x}");
                continue;
            }
            if folder.is_null() {
                folder = parent_folder;
            } else {
                release_object(parent_folder);
            }
            children.push(child as *const ITEMIDLIST);
        }
        if folder.is_null() || children.is_empty() {
            for pidl in &parsed {
                CoTaskMemFree(*pidl as *const c_void);
            }
            return Err("这些条目打不开系统菜单".to_string());
        }

        let folder_vtbl = *(folder as *mut *const ShellFolderVtbl);
        let mut menu_object: *mut c_void = std::ptr::null_mut();
        let mut reserved: u32 = 0;
        let hr = ((*folder_vtbl).get_ui_object_of)(
            folder,
            std::ptr::null_mut(),
            children.len() as u32,
            children.as_ptr() as *mut *const ITEMIDLIST,
            &IID_ICONTEXTMENU,
            &mut reserved,
            &mut menu_object,
        );
        release_object(folder);
        for pidl in &parsed {
            CoTaskMemFree(*pidl as *const c_void);
        }
        if hr < 0 || menu_object.is_null() {
            return Err(format!("GetUIObjectOf 0x{hr:08x}"));
        }

        let menu_vtbl = *(menu_object as *mut *const ContextMenuVtbl);
        let popup = CreatePopupMenu();
        if popup.is_null() {
            release_object(menu_object);
            return Err("CreatePopupMenu failed".to_string());
        }
        let hr = ((*menu_vtbl).query_context_menu)(menu_object, popup, 0, 1, 0x7FFF, CMF_NORMAL);
        if hr < 0 {
            DestroyMenu(popup);
            release_object(menu_object);
            return Err(format!("QueryContextMenu 0x{hr:08x}"));
        }

        // 「重命名」在资源管理器里由视图层提供；这里插到「删除」上方。
        // 先找「删除」，找不到再找「属性」，都没有就追加到末尾——至少功能还在。
        let anchor = {
            let mut found = None;
            'outer: for needle in ["删除", "属性"] {
                let count = GetMenuItemCount(popup);
                for index in 0..count {
                    let mut text = [0u16; 64];
                    let length = GetMenuStringW(
                        popup,
                        index as u32,
                        text.as_mut_ptr(),
                        text.len() as i32,
                        MF_BYPOSITION,
                    );
                    if length <= 0 {
                        continue;
                    }
                    let label = String::from_utf16_lossy(&text[..length as usize]);
                    if label.starts_with(needle) {
                        found = Some(index as u32);
                        break 'outer;
                    }
                }
            }
            found
        };
        // 批量选择时没有「重命名」：一次只能改一个名字。
        if children.len() == 1 {
            match anchor {
                Some(index) => {
                    InsertMenuW(
                        popup,
                        index,
                        MF_BYPOSITION | MF_STRING,
                        CMD_RENAME as usize,
                        windows_sys::core::w!("重命名(&M)"),
                    );
                }
                None => {
                    AppendMenuW(popup, MF_SEPARATOR, 0, std::ptr::null());
                    AppendMenuW(
                        popup,
                        MF_STRING,
                        CMD_RENAME as usize,
                        windows_sys::core::w!("重命名(&M)"),
                    );
                }
            }
        }

        let owner_window = if owner != 0 {
            owner as HWND
        } else {
            GetForegroundWindow()
        };
        let id = track_popup_menu(menu_object, popup, x, y, owner_window);
        DestroyMenu(popup);
        log::info!("context menu: picked id={id}");

        match id {
            0 => {}
            CMD_RENAME => choice = Some("rename"),
            other => {
                // InvokeCommand 可能同步跑上一会儿（等自己的进度窗口出来）。
                // 调用方要在这之前就知道「命令开始了」，否则这段时间收到的
                // 失焦会先把面板收掉——压缩过程中面板就没了。
                before_invoke();
                // QueryContextMenu 从 1 开始编号，调用时要用相对偏移。
                let command = CMINVOKECOMMANDINFO {
                    cbSize: std::mem::size_of::<CMINVOKECOMMANDINFO>() as u32,
                    fMask: 0,
                    hwnd: owner_window,
                    lpVerb: (other - 1) as usize as *const u8,
                    lpParameters: std::ptr::null(),
                    lpDirectory: std::ptr::null(),
                    nShow: SW_SHOWNORMAL,
                    dwHotKey: 0,
                    hIcon: std::ptr::null_mut(),
                };
                let hr = ((*menu_vtbl).invoke_command)(menu_object, &command);
                if hr < 0 {
                    release_object(menu_object);
                    return Err(format!("InvokeCommand 0x{hr:08x}"));
                }
                log::info!("context menu: invoked shell command {other}");
                // 这些命令大多是异步的：InvokeCommand 返回了，真正的活儿
                // （压缩、复制、发送到…）还在 Shell 里跑，过程中会弹自己的
                // 进度窗口抢走前台。调用方据此别把面板收起。
                choice = Some("shell");
            }
        }
        release_object(menu_object);
    }
    Ok(choice)
}

/// 把文件或文件夹删到回收站（可撤销）。
pub fn delete_to_recycle_bin(path: &std::path::Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_SILENT, SHFILEOPSTRUCTW, SHFileOperationW,
    };
    let mut from: Vec<u16> = path.as_os_str().encode_wide().collect();
    // SHFileOperation 要的是「双 NUL 结尾」的路径列表。
    from.push(0);
    from.push(0);
    // SAFETY: 结构体按文档初始化，字符串在调用期间有效。
    unsafe {
        let mut operation: SHFILEOPSTRUCTW = std::mem::zeroed();
        operation.wFunc = FO_DELETE;
        operation.pFrom = from.as_ptr();
        operation.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT) as u16;
        let result = SHFileOperationW(&mut operation);
        if result != 0 {
            return Err(format!("SHFileOperationW 0x{result:04x}"));
        }
    }
    log::info!("context menu: deleted {} to the recycle bin", path.display());
    Ok(())
}

/// 在 `parent` 下新建一个文件夹，重名时自动加序号（新建文件夹、新建文件夹 (2)…）。
pub fn create_folder(parent: &std::path::Path, base: &str) -> Result<std::path::PathBuf, String> {
    if !parent.is_dir() {
        return Err("这个位置不是一个文件夹".to_string());
    }
    for index in 1..1000 {
        let name = if index == 1 {
            base.to_string()
        } else {
            format!("{base} ({index})")
        };
        let target = parent.join(&name);
        if target.exists() {
            continue;
        }
        std::fs::create_dir(&target).map_err(|error| error.to_string())?;
        log::info!("created folder {}", target.display());
        return Ok(target);
    }
    Err("试了很多个名字都被占用了".to_string())
}

/// 在 `parent` 下新建一个空的文本文档，重名时自动加序号。
pub fn create_text_file(parent: &std::path::Path, base: &str) -> Result<std::path::PathBuf, String> {
    if !parent.is_dir() {
        return Err("这个位置不是一个文件夹".to_string());
    }
    for index in 1..1000 {
        let name = if index == 1 {
            format!("{base}.txt")
        } else {
            format!("{base} ({index}).txt")
        };
        let target = parent.join(&name);
        if target.exists() {
            continue;
        }
        std::fs::write(&target, b"").map_err(|error| error.to_string())?;
        log::info!("created file {}", target.display());
        return Ok(target);
    }
    Err("试了很多个名字都被占用了".to_string())
}
/// Windows 的文件名规则。
///
/// 之前只挡了非法字符，漏掉的几类会让系统「悄悄改名」或者直接失败：
/// `CON`/`NUL` 这类设备名、结尾的点和空格（Windows 会吃掉）、超长名字。
fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("名字不能为空".to_string());
    }
    if name
        .chars()
        .any(|c| c < ' ' || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'))
    {
        return Err("名字里有不允许的字符".to_string());
    }
    if name.ends_with(' ') || name.ends_with('.') {
        return Err("名字不能以空格或点结尾".to_string());
    }
    // 设备名不分大小写，带扩展名也算（`CON.txt` 同样保留）。
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let upper = stem.to_ascii_uppercase();
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
        "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if RESERVED.contains(&upper.as_str()) {
        return Err(format!("「{stem}」是系统保留名，换一个"));
    }
    if name.encode_utf16().count() > 255 {
        return Err("名字太长（超过 255 个字符）".to_string());
    }
    Ok(())
}
/// 在原目录里把文件改名。重名会被拒绝，不会覆盖。
pub fn rename_path(path: &std::path::Path, new_name: &str) -> Result<std::path::PathBuf, String> {
    let mut name = new_name.trim().to_string();
    // 快捷方式在格子里显示时不带后缀：改名要把原后缀补回去，否则 `foo.lnk` 会变成
    // 一个没有扩展名的文件，双击就不打开了。文件夹本来就没有扩展名，不要补。
    let has_extension = name
        .rsplit_once('.')
        .is_some_and(|(stem, ext)| !stem.is_empty() && !ext.is_empty());
    if !has_extension && !path.is_dir() {
        let original = path
            .extension()
            .and_then(|value| value.to_str())
            .map(|value| value.to_ascii_lowercase());
        if matches!(original.as_deref(), Some("lnk") | Some("url")) {
            name.push('.');
            name.push_str(original.as_deref().unwrap_or_default());
        }
    }
    validate_name(&name)?;
    let name = name.as_str();
    let parent = path.parent().ok_or_else(|| "找不到所在文件夹".to_string())?;
    let target = parent.join(name);
    if target == path {
        return Ok(target);
    }
    // Windows 不区分大小写：只改大小写时 `target.exists()` 也为 true，
    // 但那其实是同一个文件。资源管理器允许这样改名，这里也允许。
    if target.exists()
        && !target
            .to_string_lossy()
            .eq_ignore_ascii_case(&path.to_string_lossy())
    {
        return Err("已经有同名文件".to_string());
    }
    crate::shell_ops::rename(path, name)?;
    log::info!("renamed {} -> {}", path.display(), target.display());
    Ok(target)
}

/// 前台窗口是不是属于我们自己的进程。
///
/// 面板收起靠「失焦」判断，但内嵌网页是同一进程的子窗口：
/// 它抢到焦点时前台窗口仍然是我们的，这种情况不应该收起。
pub fn foreground_is_current_process() -> bool {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return false;
        }
        let mut pid = 0u32;
        windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(hwnd, &mut pid);
        pid == std::process::id()
    }
}

/// 在文件夹的**空白处**弹出资源管理器原生右键菜单（新建 / 粘贴 / 属性 / 刷新 …）。
///
/// 和文件项菜单的区别只在「怎么拿 IContextMenu」：
/// * 文件项：`IShellFolder::GetUIObjectOf(child)`
/// * 空白处：先 `BindToObject` 拿到该文件夹自己的 `IShellFolder`，
///   再 `CreateViewObject(NULL, IID_IContextMenu)`——这就是「文件夹背景菜单」。
pub fn show_folder_background_menu(
    dir: &std::path::Path,
    x: i32,
    y: i32,
    owner: isize,
    can_paste: bool,
) -> Result<Option<&'static str>, String> {
    /// 自己加的「粘贴」「新建」用高位 id，避开 Shell 的 1..0x7FFF。
    const CMD_PASTE: u32 = 0x8001;
    const CMD_NEW_FOLDER: u32 = 0x8002;
    const CMD_NEW_TEXT: u32 = 0x8003;
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    // SAFETY: PIDL / IShellFolder / IContextMenu 都在本函数内释放；菜单句柄同理。
    unsafe {
        let _ = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        let mut attributes: u32 = 0;
        let hr = SHParseDisplayName(wide.as_ptr(), std::ptr::null_mut(), &mut pidl, 0, &mut attributes);
        if hr < 0 || pidl.is_null() {
            return Err(format!("SHParseDisplayName 0x{hr:08x}"));
        }

        let mut parent: *mut c_void = std::ptr::null_mut();
        let mut child: *mut ITEMIDLIST = std::ptr::null_mut();
        let hr = SHBindToParent(pidl, &IID_ISHELLFOLDER, &mut parent, &mut child);
        if hr < 0 || parent.is_null() {
            CoTaskMemFree(pidl as *const c_void);
            return Err(format!("SHBindToParent 0x{hr:08x}"));
        }

        // 1) 拿到这个目录自己的 IShellFolder
        let parent_vtbl = *(parent as *mut *const ShellFolderVtbl);
        // 注意参数个数：BindToObject(pidl, pbc, riid, ppv) —— 多一个 IBindCtx，
        // 少写一个会让调用栈错位，直接崩进程（之前就是这么崩的）。
        let bind_to_object: unsafe extern "system" fn(
            *mut c_void,
            *const ITEMIDLIST,
            *mut c_void,
            *const GUID,
            *mut *mut c_void,
        ) -> i32 = std::mem::transmute((*parent_vtbl).bind_to_object);
        let mut dir_folder: *mut c_void = std::ptr::null_mut();
        let hr = bind_to_object(
            parent,
            child as *const ITEMIDLIST,
            std::ptr::null_mut(),
            &IID_ISHELLFOLDER,
            &mut dir_folder,
        );
        release_object(parent);
        CoTaskMemFree(pidl as *const c_void);
        if hr < 0 || dir_folder.is_null() {
            return Err(format!("BindToObject 0x{hr:08x}"));
        }

        // 2) 背景菜单 = CreateViewObject(NULL, IID_IContextMenu)
        let dir_vtbl = *(dir_folder as *mut *const ShellFolderVtbl);
        let create_view_object: unsafe extern "system" fn(
            *mut c_void,
            HWND,
            *const GUID,
            *mut *mut c_void,
        ) -> i32 = std::mem::transmute((*dir_vtbl).create_view_object);
        let mut menu_object: *mut c_void = std::ptr::null_mut();
        let hr = create_view_object(
            dir_folder,
            std::ptr::null_mut(),
            &IID_ICONTEXTMENU,
            &mut menu_object,
        );
        release_object(dir_folder);
        if hr < 0 || menu_object.is_null() {
            return Err(format!("CreateViewObject 0x{hr:08x}"));
        }

        // 3) 弹菜单（和文件项菜单同一套流程）
        let menu_vtbl = *(menu_object as *mut *const ContextMenuVtbl);
        let popup = CreatePopupMenu();
        if popup.is_null() {
            release_object(menu_object);
            return Err("CreatePopupMenu failed".to_string());
        }
        let hr = ((*menu_vtbl).query_context_menu)(menu_object, popup, 0, 1, 0x7FFF, CMF_NORMAL);
        if hr < 0 {
            DestroyMenu(popup);
            release_object(menu_object);
            return Err(format!("QueryContextMenu 0x{hr:08x}"));
        }

        // 文件夹自身的 IContextMenu 只有扩展项（Git / VS / 新建…）；
        // 标准项（粘贴 / 查看 / 刷新）在 Shell 视图对象里，这里自己补一个「粘贴」。
        InsertMenuW(
            popup,
            0,
            MF_BYPOSITION | MF_STRING | if can_paste { 0 } else { MF_GRAYED },
            CMD_PASTE as usize,
            windows_sys::core::w!("粘贴(&P)"),
        );
        InsertMenuW(popup, 1, MF_BYPOSITION | MF_SEPARATOR, 0, std::ptr::null());

        // Shell 的「新建」子菜单要靠 `IShellView` 在展开时现场生成条目：
        // HexBench 没有视图对象，菜单能弹出来，但选了什么都不会建。
        // 换成自己的两项（资源管理器里最常用的就是这两个），插回原来的位置。
        let mut new_at: Option<u32> = None;
        for index in 0..GetMenuItemCount(popup) {
            let mut text = [0u16; 96];
            let length = GetMenuStringW(
                popup,
                index as u32,
                text.as_mut_ptr(),
                text.len() as i32,
                MF_BYPOSITION,
            );
            if length <= 0 {
                continue;
            }
            let submenu = GetSubMenu(popup, index);
            if submenu.is_null() {
                continue;
            }
            let label = String::from_utf16_lossy(&text[..length as usize]);
            let plain = label.replace('&', "");
            if plain.starts_with("新建") || plain.starts_with("New") {
                new_at = Some(index as u32);
                break;
            }
        }
        if let Some(index) = new_at {
            DeleteMenu(popup, index, MF_BYPOSITION);
        }
        let new_menu = CreatePopupMenu();
        if !new_menu.is_null() {
            AppendMenuW(
                new_menu,
                MF_STRING,
                CMD_NEW_FOLDER as usize,
                windows_sys::core::w!("文件夹(&F)"),
            );
            AppendMenuW(
                new_menu,
                MF_STRING,
                CMD_NEW_TEXT as usize,
                windows_sys::core::w!("文本文档(&T)"),
            );
            let position = new_at.unwrap_or_else(|| GetMenuItemCount(popup) as u32);
            InsertMenuW(
                popup,
                position,
                MF_BYPOSITION | MF_POPUP,
                new_menu as usize,
                windows_sys::core::w!("新建(&W)"),
            );
        }

        let owner_window = if owner != 0 {
            owner as HWND
        } else {
            GetForegroundWindow()
        };
        let id = track_popup_menu(menu_object, popup, x, y, owner_window);
        DestroyMenu(popup);
        log::info!("background menu: picked id={id}");

        if id == CMD_PASTE {
            release_object(menu_object);
            return Ok(Some("paste"));
        }
        if id == CMD_NEW_FOLDER || id == CMD_NEW_TEXT {
            release_object(menu_object);
            return Ok(Some(if id == CMD_NEW_FOLDER {
                "new-folder"
            } else {
                "new-text"
            }));
        }

        if id != 0 {
            // QueryContextMenu 从 1 开始编号，InvokeCommand 用相对偏移。
            let command = CMINVOKECOMMANDINFO {
                cbSize: std::mem::size_of::<CMINVOKECOMMANDINFO>() as u32,
                fMask: 0,
                hwnd: owner_window,
                lpVerb: (id - 1) as usize as *const u8,
                lpParameters: std::ptr::null(),
                lpDirectory: std::ptr::null(),
                nShow: SW_SHOWNORMAL,
                dwHotKey: 0,
                hIcon: std::ptr::null_mut(),
            };
            let _ = ((*menu_vtbl).invoke_command)(menu_object, &command);
        }
        release_object(menu_object);
        Ok(None)
    }
}
