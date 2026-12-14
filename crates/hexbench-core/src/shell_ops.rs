//! 交给 Shell 自己做的两件事：移动文件和缩略图。
//!
//! 之前这两块都是手写的：
//!
//! - 移动 = `fs::rename` + 「文件就复制再删」的回退。跨盘移动**文件夹**时
//!   回退分支直接放弃，用户看到的是「拖过去没反应」。
//! - 缩略图根本没有，只有图标。
//!
//! `IFileOperation` 一把解决跨盘、进度条、重名询问、长路径；`IShellItemImageFactory`
//! 一次调用就能拿到指定尺寸的缩略图（照片、视频首帧、Office 预览），
//! 拿不到时它会退化成图标。

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, GetObjectW,
    HBITMAP, ReleaseDC,
};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::UI::Shell::{
    FOF_NOCONFIRMMKDIR, FOF_WANTNUKEWARNING, FOFX_ADDUNDORECORD, FileOperation, IFileOperation,
    ISharedBitmap, IShellItem, IShellItemImageFactory, IThumbnailCache, LocalThumbnailCache,
    SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_THUMBNAILONLY, WTS_INCACHEONLY,
};
use windows::core::{HSTRING, Interface, PCWSTR};

fn wide(path: &Path) -> HSTRING {
    // SHCreateItemFromParsingName 不吃 "D:/a/b.md" 这种正斜杠路径，会回
    // E_INVALIDARG。收藏目录来自配置，路径里可能全是正斜杠，统一换成反斜杠。
    let text = path.as_os_str().to_string_lossy();
    if text.contains('/') {
        HSTRING::from(text.replace('/', "\\"))
    } else {
        HSTRING::from(text.as_ref())
    }
}

/// COM 按线程初始化，每个线程第一次用之前调一次。
fn ensure_com() {
    thread_local! {
        static READY: std::cell::OnceCell<()> = const { std::cell::OnceCell::new() };
    }
    READY.with(|cell| {
        cell.get_or_init(|| {
            // SAFETY: 只影响当前线程的公寓模型；已经初始化过会返回 S_FALSE。
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            }
        });
    });
}

/// 把若干项移进 `dest`。
///
/// 走 `IFileOperation`：跨盘、进度条、重名「是否替换」、长路径都由系统处理，
/// 而且可撤销（进回收站/撤销栈）。
pub fn move_into(sources: &[PathBuf], dest: &Path) -> Result<usize, String> {
    if sources.is_empty() {
        return Ok(0);
    }
    ensure_com();
    // SAFETY: 所有指针都由 Shell 分配并在作用域结束时释放。
    unsafe {
        let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)
            .map_err(|error| format!("IFileOperation: {error}"))?;
        // 重名交给系统弹标准冲突框（替换 / 跳过），和资源管理器一致。
        // 以前加了 FOF_RENAMEONCOLLISION，等于替用户预设「保留两者」，
        // 拖同名文件进来会静默多出一个「文件 (1).txt」。
        let flags = FOF_NOCONFIRMMKDIR | FOFX_ADDUNDORECORD | FOF_WANTNUKEWARNING;
        operation
            .SetOperationFlags(flags)
            .map_err(|error| error.to_string())?;
        let target: IShellItem =
            SHCreateItemFromParsingName(&wide(dest), None).map_err(|error| format!("目标文件夹: {error}"))?;
        let mut queued = 0usize;
        for source in sources {
            let item: IShellItem = SHCreateItemFromParsingName(&wide(source), None)
                .map_err(|error| format!("{}: {error}", source.display()))?;
            operation
                .MoveItem(&item, &target, None, None)
                .map_err(|error| error.to_string())?;
            queued += 1;
        }
        if queued == 0 {
            return Ok(0);
        }
        operation.PerformOperations().map_err(|error| error.to_string())?;
        if operation
            .GetAnyOperationsAborted()
            .map_err(|error| error.to_string())?
            .as_bool()
        {
            return Err("操作已取消".to_string());
        }
        // 跳过的冲突项仍在源目录，不能当作成功，也不能再次搬运。
        let moved = sources.iter().filter(|path| {
            matches!(std::fs::symlink_metadata(path), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        }).count();
        Ok(moved)
    }
}

/// 撤销面板移动。沿用正向移动的 Shell 实现，支持跨卷目录、进度和取消。
/// 只有原路径空闲才能交给 Shell。结果也要核对，跳过或取消不能当作成功。
pub fn undo_move(current: &Path, original: &Path) -> Result<(), String> {
    let dest = original.parent().ok_or("找不到原文件夹")?;
    if current.file_name() != original.file_name() || !dest.is_dir() {
        return Err(format!("原文件夹不可用或文件名已变化：{}", original.display()));
    }
    std::fs::symlink_metadata(current)
        .map_err(|e| format!("无法读取移动后的文件 {}：{e}", current.display()))?;
    match std::fs::symlink_metadata(original) {
        Ok(_) => return Err(format!("原位置已有同名项目：{}", original.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("无法检查原位置 {}：{e}", original.display())),
    }
    let result = move_into(&[current.to_path_buf()], dest);
    if matches!(std::fs::symlink_metadata(current), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        && std::fs::symlink_metadata(original).is_ok()
    {
        return Ok(());
    }
    result.map_err(|error| format!("移回 {} 失败：{error}", original.display()))?;
    Err(format!("未能移回 {}，请检查两处文件", original.display()))
}

/// 改名：交给 `IFileOperation`，和资源管理器走同一条路（长路径、大小写、
/// 撤销记录都由系统处理）。名字合法性、重名由调用方先检查。
pub fn rename(path: &Path, new_name: &str) -> Result<(), String> {
    ensure_com();
    let mut new_wide: Vec<u16> = new_name.encode_utf16().collect();
    new_wide.push(0);
    // SAFETY: 字符串在调用期间有效；item / operation 都是本次创建的 COM 对象。
    unsafe {
        let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)
            .map_err(|error| format!("IFileOperation: {error}"))?;
        operation
            .SetOperationFlags(FOFX_ADDUNDORECORD | FOF_WANTNUKEWARNING)
            .map_err(|error| error.to_string())?;
        let item: IShellItem = SHCreateItemFromParsingName(&wide(path), None)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        operation
            .RenameItem(&item, PCWSTR(new_wide.as_ptr()), None)
            .map_err(|error| error.to_string())?;
        operation.PerformOperations().map_err(|error| error.to_string())?;
        if operation
            .GetAnyOperationsAborted()
            .map_err(|error| error.to_string())?
            .as_bool()
        {
            return Err("改名被取消".to_string());
        }
    }
    Ok(())
}

/// 删除到回收站（Explorer 会自己弹确认框）。
pub fn trash(sources: &[PathBuf]) -> Result<usize, String> {
    if sources.is_empty() {
        return Ok(0);
    }
    ensure_com();
    // SAFETY: 指针均为 Shell 所有，作用域内释放。
    unsafe {
        let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)
            .map_err(|error| format!("IFileOperation: {error}"))?;
        // FOF_ALLOWUNDO：进回收站；不加 FOF_NOCONFIRMATION，让系统弹确认。
        operation
            .SetOperationFlags(
                windows::Win32::UI::Shell::FOF_ALLOWUNDO | FOFX_ADDUNDORECORD | FOF_WANTNUKEWARNING,
            )
            .map_err(|error| error.to_string())?;
        let mut queued = 0usize;
        for source in sources {
            let item: IShellItem = SHCreateItemFromParsingName(&wide(source), None)
                .map_err(|error| format!("{}: {error}", source.display()))?;
            operation
                .DeleteItem(&item, None)
                .map_err(|error| error.to_string())?;
            queued += 1;
        }
        if queued == 0 {
            return Ok(0);
        }
        operation.PerformOperations().map_err(|error| error.to_string())?;
        if operation
            .GetAnyOperationsAborted()
            .map_err(|error| error.to_string())?
            .as_bool()
        {
            return Err("操作已取消".to_string());
        }
        Ok(queued)
    }
}

/// 静默删除到回收站：收藏里的笔记 / 图片清理用，不弹确认框。
///
/// 仍然走回收站（`FOF_ALLOWUNDO`），误删还能找回来；只是不再让系统问一遍
/// 「确定要删除吗」——面板里点删除时已经确认过了。
pub fn trash_quiet(sources: &[PathBuf]) -> Result<usize, String> {
    if sources.is_empty() {
        return Ok(0);
    }
    ensure_com();
    // SAFETY: 指针均为 Shell 所有，作用域内释放。
    unsafe {
        let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)
            .map_err(|error| format!("IFileOperation: {error}"))?;
        operation
            .SetOperationFlags(
                windows::Win32::UI::Shell::FOF_ALLOWUNDO
                    | windows::Win32::UI::Shell::FOF_NOCONFIRMATION
                    | windows::Win32::UI::Shell::FOF_SILENT
                    | windows::Win32::UI::Shell::FOF_NOERRORUI
                    | FOFX_ADDUNDORECORD
                    | FOF_WANTNUKEWARNING,
            )
            .map_err(|error| error.to_string())?;
        let mut queued = 0usize;
        for source in sources {
            let item: IShellItem = SHCreateItemFromParsingName(&wide(source), None)
                .map_err(|error| format!("{}: {error}", source.display()))?;
            operation
                .DeleteItem(&item, None)
                .map_err(|error| error.to_string())?;
            queued += 1;
        }
        if queued == 0 {
            return Ok(0);
        }
        operation.PerformOperations().map_err(|error| error.to_string())?;
        if operation
            .GetAnyOperationsAborted()
            .map_err(|error| error.to_string())?
            .as_bool()
        {
            return Err("操作已取消".to_string());
        }
        Ok(queued)
    }
}

/// 复制若干项到 `dest`（走 IFileOperation，带进度条和重名询问）。
pub fn copy_into(sources: &[PathBuf], dest: &Path) -> Result<usize, String> {
    if sources.is_empty() {
        return Ok(0);
    }
    ensure_com();
    // SAFETY: 同上。
    unsafe {
        let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)
            .map_err(|error| format!("IFileOperation: {error}"))?;
        operation
            .SetOperationFlags(FOF_NOCONFIRMMKDIR | FOFX_ADDUNDORECORD | FOF_WANTNUKEWARNING)
            .map_err(|error| error.to_string())?;
        let target: IShellItem =
            SHCreateItemFromParsingName(&wide(dest), None).map_err(|error| format!("目标文件夹: {error}"))?;
        let mut queued = 0usize;
        for source in sources {
            let item: IShellItem = SHCreateItemFromParsingName(&wide(source), None)
                .map_err(|error| format!("{}: {error}", source.display()))?;
            operation
                .CopyItem(&item, &target, None, None)
                .map_err(|error| error.to_string())?;
            queued += 1;
        }
        if queued == 0 {
            return Ok(0);
        }
        operation.PerformOperations().map_err(|error| error.to_string())?;
        if operation
            .GetAnyOperationsAborted()
            .map_err(|error| error.to_string())?
            .as_bool()
        {
            return Err("操作已取消".to_string());
        }
        Ok(queued)
    }
}

/// 剪贴板经常被别的程序短暂占着（输入法、剪贴板历史、浏览器）。资源管理器
/// 也是重试几次；只试一次的话，`Ctrl+X` 会偶尔静默地什么都没写进去。
fn open_clipboard_with_retry() -> bool {
    use windows::Win32::System::DataExchange::OpenClipboard;
    for _ in 0..8 {
        // SAFETY: 只是尝试取得剪贴板所有权，拿不到就等一会儿再试。
        if unsafe { OpenClipboard(None) }.is_ok() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    false
}

/// 把文件列表写进剪贴板（`CF_HDROP`），`cut=true` 时附带「剪切」标记。
///
/// 这样我们自己的粘贴、以及资源管理器的粘贴都能用同一份数据。
pub fn clipboard_set_files(paths: &[PathBuf], cut: bool) -> Result<(), String> {
    use windows::Win32::Foundation::GlobalFree;
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::Win32::System::Ole::CF_HDROP;

    if paths.is_empty() {
        return Err("没有要复制的文件".to_string());
    }
    // DROPFILES + 双 0 结尾的宽字符路径列表
    let mut payload: Vec<u16> = Vec::new();
    for path in paths {
        use std::os::windows::ffi::OsStrExt;
        payload.extend(path.as_os_str().encode_wide());
        payload.push(0);
    }
    payload.push(0);

    #[repr(C)]
    struct DropFiles {
        p_files: u32,
        pt_x: i32,
        pt_y: i32,
        f_nc: i32,
        f_wide: i32,
    }
    let header = std::mem::size_of::<DropFiles>();
    let bytes = header + payload.len() * 2;
    // SAFETY: 全程持锁操作剪贴板，分配的内存所有权交给系统。
    unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes).map_err(|error| error.to_string())?;
        let pointer = GlobalLock(handle) as *mut u8;
        if pointer.is_null() {
            let _ = GlobalFree(Some(handle));
            return Err("GlobalLock 失败".to_string());
        }
        let drop_files = DropFiles {
            p_files: header as u32,
            pt_x: 0,
            pt_y: 0,
            f_nc: 0,
            f_wide: 1,
        };
        std::ptr::copy_nonoverlapping(&drop_files as *const DropFiles as *const u8, pointer, header);
        std::ptr::copy_nonoverlapping(
            payload.as_ptr() as *const u8,
            pointer.add(header),
            payload.len() * 2,
        );
        let _ = GlobalUnlock(handle);
        if !open_clipboard_with_retry() {
            let _ = GlobalFree(Some(handle));
            return Err("剪贴板被其他程序占用，稍后再试".to_string());
        }
        let _ = EmptyClipboard();
        if let Err(error) = SetClipboardData(
            CF_HDROP.0 as u32,
            Some(windows::Win32::Foundation::HANDLE(handle.0)),
        ) {
            // 失败也要把剪贴板交还，否则会把其他程序挡在外面；失败时
            // SetClipboardData 不会接管这块内存，得自己释放。
            let _ = CloseClipboard();
            let _ = GlobalFree(Some(handle));
            return Err(error.to_string());
        }
        // 剪切标记：Preferred DropEffect。
        // 名字必须带结尾 NUL：RegisterClipboardFormat 不会替你补。
        let name: Vec<u16> = "Preferred DropEffect\0".encode_utf16().collect();
        let format = RegisterClipboardFormatW(windows::core::PCWSTR(name.as_ptr()));
        // DROPEFFECT_MOVE = 2，DROPEFFECT_COPY = 1
        let effect: u32 = if cut { 2 } else { 1 };
        if let Ok(extra) = GlobalAlloc(GMEM_MOVEABLE, 4) {
            let cell = GlobalLock(extra) as *mut u32;
            if !cell.is_null() {
                *cell = effect;
                let _ = GlobalUnlock(extra);
                let written = SetClipboardData(format, Some(windows::Win32::Foundation::HANDLE(extra.0)));
                if let Err(error) = &written {
                    log::warn!("clipboard: drop effect 写入失败 format={format}: {error}");
                    let _ = GlobalFree(Some(extra));
                }
                log::debug!(
                    "clipboard: wrote effect={effect} format={format} ok={}",
                    written.is_ok()
                );
            } else {
                let _ = GlobalFree(Some(extra));
            }
        }
        let _ = CloseClipboard();
    }
    Ok(())
}

/// 读剪贴板里的文件列表，以及是不是「剪切」。
#[allow(clippy::type_complexity)]
pub fn clipboard_get_files() -> Option<(Vec<PathBuf>, bool)> {
    // 刚写完剪贴板立刻读，自定义格式偶尔要晚十几毫秒才出现 —— 实测同一进程
    // 写完后第一次读会读不到 DropEffect，`Ctrl+X` 紧跟 `Ctrl+V` 就退化成复制。
    for attempt in 0..3 {
        let (paths, effect) = clipboard_read_files()?;
        match effect {
            Some(value) => return Some((paths, value & 2 != 0)),
            None if attempt < 2 => {
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            None => return Some((paths, false)),
        }
    }
    None
}

/// 读一次剪贴板。`None` 表示没有文件；第二个值 `None` 表示有文件、但剪切
/// 标记还没读到（调用方决定要不要稍后再读）。
fn clipboard_read_files() -> Option<(Vec<PathBuf>, Option<u32>)> {
    use windows::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, RegisterClipboardFormatW,
    };
    use windows::Win32::System::Ole::CF_HDROP;
    use windows::Win32::UI::Shell::DragQueryFileW;

    // SAFETY: 只在持锁期间读，读到的路径立刻拷贝成 owned 数据。
    unsafe {
        if !open_clipboard_with_retry() {
            return None;
        }
        if IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_err() {
            let _ = CloseClipboard();
            return None;
        }
        let handle = match GetClipboardData(CF_HDROP.0 as u32) {
            Ok(handle) => handle,
            Err(_) => {
                let _ = CloseClipboard();
                return None;
            }
        };
        let drop = windows::Win32::UI::Shell::HDROP(handle.0);
        let count = DragQueryFileW(drop, 0xFFFF_FFFF, None);
        let mut paths = Vec::new();
        for index in 0..count {
            let length = DragQueryFileW(drop, index, None);
            if length == 0 {
                continue;
            }
            let mut buffer = vec![0u16; length as usize + 1];
            let written = DragQueryFileW(drop, index, Some(&mut buffer));
            if written == 0 {
                continue;
            }
            buffer.truncate(written as usize);
            paths.push(PathBuf::from(String::from_utf16_lossy(&buffer)));
        }
        // 剪切标记：名字必须带结尾 NUL，否则注册到的是另一段内存。
        let name: Vec<u16> = "Preferred DropEffect\0".encode_utf16().collect();
        let format = RegisterClipboardFormatW(windows::core::PCWSTR(name.as_ptr()));
        let mut effect_value = None;
        if let Ok(effect_handle) = GetClipboardData(format) {
            let pointer = windows::Win32::System::Memory::GlobalLock(windows::Win32::Foundation::HGLOBAL(
                effect_handle.0,
            )) as *const u32;
            if !pointer.is_null() {
                effect_value = Some(*pointer);
                let _ = windows::Win32::System::Memory::GlobalUnlock(windows::Win32::Foundation::HGLOBAL(
                    effect_handle.0,
                ));
            }
        }
        let _ = CloseClipboard();
        if paths.is_empty() {
            return None;
        }
        Some((paths, effect_value))
    }
}

/// 粘贴：读剪贴板，再按「复制 / 剪切」执行到 `dest`。
///
/// 剪贴板里是图片（截图工具、浏览器「复制图片」）而不是文件时，直接存成 PNG：
/// 系统资源管理器不给这种粘贴落地，但截图之后最常做的就是「粘到某个文件夹里」。
pub fn paste_into(dest: &Path) -> Result<usize, String> {
    // Shell 冲突对话框可能停留几分钟，期间用户可以复制别的内容。
    let sequence = unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() };
    let Some((paths, cut)) = clipboard_get_files() else {
        if let Some(saved) = save_clipboard_image(dest)? {
            log::info!("paste: image saved to {}", saved.display());
            return Ok(1);
        }
        log::warn!("paste: clipboard has neither files nor an image");
        return Err("剪贴板里没有可粘贴的内容".to_string());
    };
    // 剪贴板里的条目可能已经被别处删掉 / 移走：跳过失效的那些，剩下的照常
    // 粘贴，别让一个旧路径把整批操作顶掉（IFileOperation 有一项建不出来就整批不做）。
    let paths: Vec<PathBuf> = paths
        .into_iter()
        .filter(|path| std::fs::symlink_metadata(path).is_ok())
        .collect();
    if paths.is_empty() {
        log::warn!("paste: every clipboard entry is gone");
        return Err("文件已经不在了".to_string());
    }
    log::info!("paste: {} items cut={cut} -> {}", paths.len(), dest.display());
    if cut {
        let moved = move_into(&paths, dest)?;
        log::info!("paste: moved {moved}");
        // 剪切完成后清空剪贴板，和资源管理器一致。
        if moved == paths.len() {
            clear_cut_if_unchanged(sequence);
        }
        Ok(moved)
    } else {
        let copied = copy_into(&paths, dest)?;
        log::info!("paste: copied {copied}");
        Ok(copied)
    }
}

/// 剪贴板里有没有能粘贴的东西：文件列表，或者一张图片。
pub fn clipboard_has_pasteable() -> bool {
    clipboard_get_files().is_some() || clipboard_has_image()
}

/// 剪贴板里有没有图片（截图、浏览器「复制图片」、画图……）。
pub fn clipboard_has_image() -> bool {
    use windows::Win32::System::DataExchange::IsClipboardFormatAvailable;
    use windows::Win32::System::Ole::{CF_BITMAP, CF_DIB};

    // SAFETY: 只查询剪贴板上有哪些格式，不改动任何东西。
    unsafe {
        IsClipboardFormatAvailable(CF_DIB.0 as u32).is_ok()
            || IsClipboardFormatAvailable(CF_BITMAP.0 as u32).is_ok()
            || png_clipboard_format().is_some_and(|format| IsClipboardFormatAvailable(format).is_ok())
    }
}

/// 「PNG」这个自定义剪贴板格式的 id（Chromium 系的程序复制图片时会写它）。
fn png_clipboard_format() -> Option<u32> {
    use windows::Win32::System::DataExchange::RegisterClipboardFormatW;

    let name: Vec<u16> = "PNG\0".encode_utf16().collect();
    // SAFETY: 名字以 NUL 结尾，函数只做格式注册。
    let format = unsafe { RegisterClipboardFormatW(PCWSTR(name.as_ptr())) };
    (format != 0).then_some(format)
}

/// 把剪贴板里的图片存成 PNG 文件。返回新建的路径；剪贴板里没有图片就是 `Ok(None)`。
pub fn save_clipboard_image(dest: &Path) -> Result<Option<PathBuf>, String> {
    if !dest.is_dir() {
        return Err("这个位置不是一个文件夹".to_string());
    }
    let Some(bytes) = clipboard_image_png() else {
        return Ok(None);
    };
    let path = unique_image_path(dest);
    std::fs::write(&path, &bytes).map_err(|error| error.to_string())?;
    log::info!("paste: image written to {}", path.display());
    Ok(Some(path))
}

/// 从剪贴板读一张图，统一转成 PNG 字节。
///
/// 先看「PNG」格式（浏览器复制图片时原样放着 PNG，透明和色彩都不用重算），
/// 再退到 `CF_DIB`（截图工具、画图），最后才用 `CF_BITMAP`（老程序只给位图）。
fn clipboard_image_png() -> Option<Vec<u8>> {
    use windows::Win32::System::DataExchange::CloseClipboard;

    if !open_clipboard_with_retry() {
        log::warn!("paste: clipboard is busy");
        return None;
    }
    // SAFETY: 剪贴板已经打开，读到的句柄在 CloseClipboard 之前一直有效；
    // 这里只读不写，读完立刻关。
    let result = unsafe { read_clipboard_image() };
    // SAFETY: 配对上面的 OpenClipboard。
    let _ = unsafe { CloseClipboard() };
    result
}

unsafe fn read_clipboard_image() -> Option<Vec<u8>> {
    use windows::Win32::System::DataExchange::{GetClipboardData, IsClipboardFormatAvailable};
    use windows::Win32::System::Ole::{CF_BITMAP, CF_DIB};

    // 1. 「PNG」格式：字节就是现成的 PNG。
    if let Some(format) = png_clipboard_format() {
        if unsafe { IsClipboardFormatAvailable(format) }.is_ok() {
            if let Some(bytes) = unsafe { clipboard_bytes(format) } {
                if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
                    return Some(bytes);
                }
                log::warn!("paste: clipboard PNG format is not a PNG ({} bytes)", bytes.len());
            }
        }
    }

    // 2. CF_DIB：截图工具和画图都放这个，自己解成 RGBA 再编码。
    if unsafe { IsClipboardFormatAvailable(CF_DIB.0 as u32) }.is_ok() {
        if let Some(dib) = unsafe { clipboard_bytes(CF_DIB.0 as u32) } {
            if let Some((rgba, width, height)) = dib_to_rgba(&dib) {
                return encode_png(width, height, &rgba);
            }
            log::warn!("paste: unsupported DIB ({} bytes)", dib.len());
        }
    }

    // 3. CF_BITMAP：只有位图的老程序。位图归剪贴板所有，不能 DeleteObject。
    if unsafe { IsClipboardFormatAvailable(CF_BITMAP.0 as u32) }.is_ok() {
        if let Ok(handle) = unsafe { GetClipboardData(CF_BITMAP.0 as u32) } {
            if !handle.is_invalid() {
                if let Some((rgba, width, height)) = unsafe { bitmap_to_rgba(HBITMAP(handle.0)) } {
                    return encode_png(width, height, &rgba);
                }
            }
        }
    }
    None
}

/// 读一个剪贴板格式的全部字节（`GlobalLock` 拷出来，不接管所有权）。
unsafe fn clipboard_bytes(format: u32) -> Option<Vec<u8>> {
    use windows::Win32::System::DataExchange::GetClipboardData;
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

    let handle = unsafe { GetClipboardData(format) }.ok()?;
    if handle.is_invalid() {
        return None;
    }
    let memory = windows::Win32::Foundation::HGLOBAL(handle.0);
    // SAFETY: 句柄来自剪贴板且剪贴板开着；读完解锁，内存仍归系统。
    unsafe {
        let pointer = GlobalLock(memory);
        if pointer.is_null() {
            return None;
        }
        let size = GlobalSize(memory);
        let bytes = std::slice::from_raw_parts(pointer as *const u8, size).to_vec();
        let _ = GlobalUnlock(memory);
        Some(bytes)
    }
}

/// `CF_DIB` 的原始字节 → RGBA。只处理截图和复制图片常见的 24/32 位无压缩格式。
fn dib_to_rgba(dib: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    if dib.len() < 40 {
        return None;
    }
    let header_size = u32::from_le_bytes(dib[0..4].try_into().ok()?) as usize;
    if header_size < 40 || dib.len() < header_size {
        return None;
    }
    let width = i32::from_le_bytes(dib[4..8].try_into().ok()?);
    let height = i32::from_le_bytes(dib[8..12].try_into().ok()?);
    let bit_count = u16::from_le_bytes(dib[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);
    // BI_RGB 之外（RLE、位域）先不处理：截图和浏览器都不会给这些格式。
    if width <= 0 || height == 0 || compression != 0 {
        return None;
    }
    let bytes_per_pixel = match bit_count {
        24 => 3usize,
        32 => 4usize,
        _ => return None,
    };
    let width = width as usize;
    let top_down = height < 0;
    let height = height.unsigned_abs() as usize;
    let stride = (width * bytes_per_pixel + 3) & !3;
    if dib.len() < header_size + stride * height {
        return None;
    }

    let mut rgba = vec![0u8; width * height * 4];
    // 32 位 DIB 的 alpha 常常整片是 0（GDI 截图就是），那是「没有 alpha」而不是
    // 全透明——照搬会把整张图存成透明的。
    let opaque =
        bytes_per_pixel == 3 || (0..width * height).all(|pixel| dib[header_size + pixel * 4 + 3] == 0);
    for y in 0..height {
        // DIB 默认自下而上；高度为负时才是自上而下。
        let row = if top_down { y } else { height - 1 - y };
        let source = header_size + row * stride;
        for x in 0..width {
            let from = source + x * bytes_per_pixel;
            let to = (y * width + x) * 4;
            rgba[to] = dib[from + 2];
            rgba[to + 1] = dib[from + 1];
            rgba[to + 2] = dib[from];
            rgba[to + 3] = if bytes_per_pixel == 4 && !opaque {
                dib[from + 3]
            } else {
                255
            };
        }
    }
    Some((rgba, width as u32, height as u32))
}

fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(rgba).ok()?;
    }
    Some(out)
}

/// 「截图 2026-11-18 14-30-12.png」，重名就加序号。
fn unique_image_path(dest: &Path) -> PathBuf {
    let stamp = local_stamp();
    for index in 1..1000 {
        let name = if index == 1 {
            format!("截图 {stamp}.png")
        } else {
            format!("截图 {stamp} ({index}).png")
        };
        let target = dest.join(name);
        if !target.exists() {
            return target;
        }
    }
    dest.join(format!("截图 {stamp} {}.png", std::process::id()))
}

/// 本地时间「2026-11-18 14-30-12」：文件名里不能用冒号。
fn local_stamp() -> String {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;

    let mut time: windows_sys::Win32::Foundation::SYSTEMTIME = unsafe { std::mem::zeroed() };
    // SAFETY: 只是把当前本地时间填进这块栈内存。
    unsafe { GetLocalTime(&mut time) };
    format!(
        "{:04}-{:02}-{:02} {:02}-{:02}-{:02}",
        time.wYear, time.wMonth, time.wDay, time.wHour, time.wMinute, time.wSecond
    )
}

/// 持有剪贴板期间比对序号，不能清掉用户刚复制的新内容。
fn clear_cut_if_unchanged(sequence: u32) {
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard};
    use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;
    // SAFETY: 仅在成功打开后调用清空和关闭。序号不可用时保留剪贴板。
    unsafe {
        if sequence != 0 && open_clipboard_with_retry() {
            if GetClipboardSequenceNumber() == sequence {
                let _ = EmptyClipboard();
            }
            let _ = CloseClipboard();
        }
    }
}

/// 把之前删除（进回收站）的文件还原到原位置。
///
/// Windows 的回收站是「每卷一个」：`<卷>:\$Recycle.Bin\<SID>\` 下成对放
/// `$I<id>`（元数据，里面有原始完整路径）和 `$R<id>`（实际内容）。
/// 这里按原始路径找到对应的一对，把 `$R` 搬回去、删掉 `$I`，
/// 效果就等于在回收站里点「还原」。
pub fn restore_trashed(original: &std::path::Path) -> Result<(), String> {
    use std::path::Component;

    let prefix = match original.components().next() {
        Some(Component::Prefix(prefix)) => prefix.as_os_str().to_string_lossy().to_string(),
        _ => return Err("只能还原本机磁盘上的文件".to_string()),
    };
    let bin = std::path::PathBuf::from(format!("{prefix}\\$Recycle.Bin"));
    if original.exists() {
        return Err(format!("{} 已经存在了", original.display()));
    }

    let want = original.to_string_lossy().to_lowercase();
    let Ok(sids) = std::fs::read_dir(&bin) else {
        return Err("读不到回收站".to_string());
    };
    // 同一路径可能删过不止一次（删掉、重建、再删）：回收站里会有多条记录。
    // 按 $I 里的删除时间挑最新的一条，否则可能把旧版本还原回来。
    let mut best: Option<(u64, std::path::PathBuf, std::path::PathBuf)> = None;
    for sid in sids.flatten() {
        let Ok(entries) = std::fs::read_dir(sid.path()) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.starts_with("$I") || name.len() < 3 {
                continue;
            }
            let Ok(bytes) = std::fs::read(entry.path()) else {
                continue;
            };
            if bytes.len() < 28 {
                continue;
            }
            let version = u64::from_le_bytes(bytes[0..8].try_into().unwrap_or([0; 8]));
            if version != 2 {
                continue;
            }
            // 8 字节版本、8 字节大小、8 字节删除时间（FILETIME）。
            let deleted = u64::from_le_bytes(bytes[16..24].try_into().unwrap_or([0; 8]));
            let length = u32::from_le_bytes(bytes[24..28].try_into().unwrap_or([0; 4])) as usize;
            if length == 0 || bytes.len() < 28 + length * 2 {
                continue;
            }
            let utf16: Vec<u16> = bytes[28..28 + length * 2]
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .take_while(|code| *code != 0)
                .collect();
            let recorded = String::from_utf16_lossy(&utf16);
            if recorded.to_lowercase() != want {
                continue;
            }
            let payload = entry.path().with_file_name(format!("$R{}", &name[2..]));
            if !payload.exists() {
                continue;
            }
            if best.as_ref().is_none_or(|(seen, _, _)| deleted > *seen) {
                best = Some((deleted, entry.path(), payload));
            }
        }
    }
    let Some((_, metadata, payload)) = best else {
        return Err(format!("回收站里找不到 {}（可能已经被清空）", original.display()));
    };
    if let Some(parent) = original.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::rename(&payload, original).map_err(|error| format!("还原 {}: {error}", original.display()))?;
    let _ = std::fs::remove_file(&metadata);
    log::info!("restore: {} 已还原", original.display());
    Ok(())
}
/// 只从**系统缩略图缓存**里取，不触发抽取：命中就立刻返回，没命中也是立刻
/// 放弃。资源管理器用的是同一份缓存，所以它显示过的图这里多半也有。
pub fn thumbnail_cached_rgba(path: &Path, size: u32) -> Option<(Vec<u8>, u32, u32)> {
    ensure_com();
    // SAFETY: 位图归 ISharedBitmap 所有（Detach 才会转移所有权），读完随接口
    // 一起释放，这里不能 DeleteObject。
    unsafe {
        let cache: IThumbnailCache = CoCreateInstance(&LocalThumbnailCache, None, CLSCTX_ALL).ok()?;
        let item: IShellItem = SHCreateItemFromParsingName(&wide(path), None).ok()?;
        let mut thumb: Option<ISharedBitmap> = None;
        cache
            .GetThumbnail(&item, size, WTS_INCACHEONLY, Some(&mut thumb), None, None)
            .ok()?;
        // thumb 必须活到读完之后：ISharedBitmap 只是位图的引用计数包装，
        // 一释放位图就可能被系统回收（之前写成 `thumb?` 临时值，读的时候已经无效）。
        let thumb = thumb?;
        let bitmap = thumb.GetSharedBitmap().ok()?;
        bitmap_to_rgba(bitmap)
    }
}

/// 取缩略图（RGBA）。拿不到缩略图时 Shell 会退化成图标，两者都失败才返回 None。
pub fn thumbnail_rgba(path: &Path, size: u32) -> Option<(Vec<u8>, u32, u32)> {
    ensure_com();
    // SAFETY: bitmap 由 Shell 返回，读完立刻释放。
    unsafe {
        let factory: IShellItemImageFactory = SHCreateItemFromParsingName(&wide(path), None).ok()?;
        let want = SIZE {
            cx: size as i32,
            cy: size as i32,
        };
        // 先只要真缩略图（照片/视频/文档）；没有的话再退一步要图标。
        let bitmap: HBITMAP = factory
            .GetImage(want, SIIGBF_BIGGERSIZEOK | SIIGBF_THUMBNAILONLY)
            .or_else(|_| factory.GetImage(want, SIIGBF_BIGGERSIZEOK))
            .ok()?;
        let result = bitmap_to_rgba(bitmap);
        let _ = DeleteObject(bitmap.into());
        result
    }
}

unsafe fn bitmap_to_rgba(bitmap: HBITMAP) -> Option<(Vec<u8>, u32, u32)> {
    unsafe {
        let mut info = BITMAP::default();
        let inspected = GetObjectW(
            bitmap.into(),
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut info as *mut BITMAP as *mut std::ffi::c_void),
        );
        if inspected == 0 || info.bmWidth <= 0 || info.bmHeight == 0 {
            return None;
        }
        let width = info.bmWidth as u32;
        let height = info.bmHeight.unsigned_abs();

        let mut header = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                // 负高度 = 从上往下，省得再翻一次。
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        let dc = GetDC(None);
        let lines = GetDIBits(
            dc,
            bitmap,
            0,
            height,
            Some(pixels.as_mut_ptr().cast()),
            &mut header,
            DIB_RGB_COLORS,
        );
        ReleaseDC(None, dc);
        if lines == 0 {
            return None;
        }

        // BGRA → RGBA；整张图不带 alpha 的（图标多半是）补成不透明。
        let opaque = pixels.chunks_exact(4).all(|pixel| pixel[3] == 0);
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.swap(0, 2);
            if opaque {
                pixel[3] = 255;
            }
        }
        Some((pixels, width, height))
    }
}

/// 给任意一组路径（可以跨目录）造一个数据对象，用来拖出去。
///
/// 之前是 `SHCreateDataObject`，它要求所有项属于同一个父目录，于是跨目录的
/// 多选会被**静默丢掉一部分**。改成先用 `SHParseDisplayName` 拿到绝对 PIDL，
/// 再 `SHCreateShellItemArrayFromIDLists` + `BindToHandler(BHID_DataObject)`，
/// 就能一次拖任意组合。
pub fn data_object_for(paths: &[PathBuf]) -> Option<*mut std::ffi::c_void> {
    if paths.is_empty() {
        return None;
    }
    ensure_com();
    // SAFETY: PIDL 由 Shell 分配，用完统一 CoTaskMemFree。
    unsafe {
        use windows::Win32::System::Com::CoTaskMemFree;
        use windows::Win32::UI::Shell::Common::ITEMIDLIST;
        use windows::Win32::UI::Shell::{
            BHID_DataObject, SHCreateShellItemArrayFromIDLists, SHParseDisplayName,
        };

        let mut pidls: Vec<*const ITEMIDLIST> = Vec::new();
        for path in paths {
            let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
            let parsed = SHParseDisplayName(&wide(path), None, &mut pidl, 0, None);
            if parsed.is_err() || pidl.is_null() {
                for done in &pidls {
                    CoTaskMemFree(Some(*done as *const std::ffi::c_void));
                }
                return None;
            }
            pidls.push(pidl);
        }

        let array = SHCreateShellItemArrayFromIDLists(&pidls);
        for pidl in &pidls {
            CoTaskMemFree(Some(*pidl as *const std::ffi::c_void));
        }
        let array = array.ok()?;
        let data: windows::Win32::System::Com::IDataObject =
            array.BindToHandler(None, &BHID_DataObject).ok()?;
        Some(data.into_raw())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_uses_backslashes_for_shell_paths() {
        // 收藏目录的配置可能是 "D:/notes"；Shell 接口只认反斜杠。
        assert_eq!(wide(Path::new("D:/notes/a.md")).to_string(), r"D:\notes\a.md");
        assert_eq!(wide(Path::new(r"D:\notes\a.md")).to_string(), r"D:\notes\a.md");
    }
}
