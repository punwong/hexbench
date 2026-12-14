use super::directory::{LauncherItem, LauncherPage, for_each_item, list_folder};
use super::launcher_window::{
    LAUNCHER_MENU_OPEN, hide_launcher, launcher_appearance, now_millis, panel_visible, reveal_launcher,
};
use super::*;

/// 在中转站的当前目录里新建文件夹（重名自动加序号）。
/// 在某个目录下新建一个子文件夹（面板右键「新建分类」用）。
#[tauri::command]
pub(super) fn launcher_create_dir(parent: String, name: String) -> Result<String, String> {
    let name = name.trim().trim_end_matches(['.', ' ']);
    if name.is_empty() {
        return Err("名字不能为空".to_string());
    }
    if name.chars().any(|c| "\\/:*?\"<>|".contains(c)) {
        return Err("名字里不能有 \\ / : * ? \" < > |".to_string());
    }
    let dir = PathBuf::from(&parent).join(name);
    std::fs::create_dir_all(&dir).map_err(|error| format!("建不了这个文件夹：{error}"))?;
    log::info!("launcher: created category {}", dir.display());
    Ok(dir.to_string_lossy().to_string())
}
#[tauri::command]
pub(super) fn launcher_new_folder(parent: String) -> Result<String, String> {
    let target = hexbench_core::sys::create_folder(std::path::Path::new(&parent), "新建文件夹")?;
    let created = std::fs::metadata(&target)
        .ok()
        .and_then(|meta| meta.created().ok());
    push_undo(UndoOp::NewFolder {
        path: target.clone(),
        created,
    });
    Ok(target.to_string_lossy().to_string())
}
/// 某个分类（也就是某个子文件夹）里的条目。
#[tauri::command]
pub(super) async fn launcher_items(path: String, with_icons: Option<bool>) -> Vec<LauncherItem> {
    // 图标要问 Shell（每张几十毫秒），必须离开界面线程，否则一屏图标就能把
    // 面板卡住一秒以上。也可以先只要名字，图标后面再补。
    let with_icons = with_icons.unwrap_or(true);
    tauri::async_runtime::spawn_blocking(move || list_folder(std::path::Path::new(&path), with_icons))
        .await
        .unwrap_or_default()
}

/// 流式列目录：一页一页推给面板，大目录也能立刻出前几屏。
///
/// 这里不排序——面板按自己的排序规则排，而且排序需要拿到全部条目，
/// 那就又退化成一次性加载了。
#[tauri::command]
pub(super) async fn launcher_items_stream(
    path: String,
    on_page: tauri::ipc::Channel<LauncherPage>,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        const PAGE: usize = 400;
        let mut batch: Vec<LauncherItem> = Vec::with_capacity(PAGE);
        let mut send_error: Option<String> = None;
        for_each_item(std::path::Path::new(&path), false, |item| {
            batch.push(item);
            if batch.len() < PAGE {
                return true;
            }
            let page = LauncherPage {
                items: std::mem::take(&mut batch),
                done: false,
            };
            if let Err(error) = on_page.send(page) {
                send_error = Some(error.to_string());
                return false;
            }
            true
        });
        if send_error.is_none() {
            let _ = on_page.send(LauncherPage {
                items: batch,
                done: true,
            });
        }
        send_error.map_or(Ok(()), Err)
    })
    .await
    .map_err(|error| error.to_string())?
}

/// 一次最多同时抽几张图。缩略图是「读盘 + 解码」，几路并行能把整屏的等待
/// 摊薄；再多就开始抢磁盘和 Shell 的缩略图服务，收益很小。
const ICON_WORKERS: usize = 6;

/// 后台抽好一张图标后推给前端的载荷。
#[derive(Clone, Serialize)]
pub(super) struct LauncherIcon {
    pub(super) path: String,
    pub(super) key: Option<String>,
}

/// 抽取队列：两档优先级。屏幕上看得见的那一屏先抽，往后预取的排在后面——
/// 快速滚动时新一屏的请求不能被前面预取的几百张堵住。
/// （任务和唤醒信号分开：信号走 mpsc，任务留在队列里好重新排序。）
#[derive(Default)]
struct IconQueues {
    visible: std::collections::VecDeque<(AppHandle, String)>,
    ahead: std::collections::VecDeque<(AppHandle, String)>,
}

static ICON_QUEUE: Mutex<Option<IconQueues>> = Mutex::new(None);
static ICON_WAKE: std::sync::OnceLock<std::sync::mpsc::Sender<()>> = std::sync::OnceLock::new();

/// 固定 6 个长驻线程碰 Shell：滚得再快也不会一下子开几十个线程抢磁盘。
/// 线程里第一次取图时各自初始化 COM 公寓，之后一直复用。
fn icon_wake() -> &'static std::sync::mpsc::Sender<()> {
    ICON_WAKE.get_or_init(|| {
        let (wake, sleep) = std::sync::mpsc::channel::<()>();
        let sleep = Arc::new(Mutex::new(sleep));
        for _ in 0..ICON_WORKERS {
            let sleep = Arc::clone(&sleep);
            thread::spawn(move || {
                loop {
                    let woken = sleep.lock().unwrap_or_else(|error| error.into_inner()).recv();
                    if woken.is_err() {
                        return;
                    }
                    let task = {
                        let mut guard = ICON_QUEUE.lock().unwrap_or_else(|error| error.into_inner());
                        let queues = guard.get_or_insert_with(IconQueues::default);
                        queues.visible.pop_front().or_else(|| queues.ahead.pop_front())
                    };
                    if let Some((app, raw)) = task {
                        extract_icon(&app, &raw);
                    }
                }
            });
        }
        wake
    })
}

fn extract_icon(app: &AppHandle, raw: &str) {
    let path = PathBuf::from(raw);
    // 可见区、预取和滚动会重复请求同一批路径，先来先抽。
    let Some(_claim) = hexbench_core::icons::claim_extraction(&path) else {
        return;
    };
    let is_dir = path.is_dir();
    let mut key = hexbench_core::icons::icon_key(&path, is_dir);
    if key.is_none() {
        // Shell 偶发抽风一次就被记 5 分钟，这里立刻抹掉重试，
        // 别让一次失败变成「这个文件永远只有图标」。
        hexbench_core::icons::forget_miss(&path);
        thread::sleep(Duration::from_millis(150));
        key = hexbench_core::icons::icon_key(&path, is_dir);
    }
    let _ = app.emit(
        "launcher-icon",
        LauncherIcon {
            path: raw.to_string(),
            key,
        },
    );
}

/// 批量补图标：`(路径, 缓存键)`，前端用 `hbicon://<键>` 直接取图。
///
/// 缓存命中的随返回值立刻给；没命中的丢到抽取队列，**抽完一张发一条
/// `launcher-icon`**——不能等整批，一批里最慢的那张（大视频、网络盘）
/// 会把整批已经抽好的图标一起扣住，看起来就是「缩略图加载得很慢」。
#[tauri::command]
pub(super) async fn launcher_icons(
    app: AppHandle,
    paths: Vec<String>,
    ahead: Option<Vec<String>>,
) -> Vec<(String, Option<String>)> {
    let mut ready = Vec::new();
    let mut visible_todo = Vec::new();
    let mut later_todo = Vec::new();
    for raw in paths {
        let path = PathBuf::from(&raw);
        match hexbench_core::icons::cached_icon_key(&path) {
            Some(key) => ready.push((raw, key)),
            None => visible_todo.push(raw),
        }
    }
    for raw in ahead.unwrap_or_default() {
        let path = PathBuf::from(&raw);
        match hexbench_core::icons::cached_icon_key(&path) {
            Some(key) => ready.push((raw, key)),
            None => later_todo.push(raw),
        }
    }
    if visible_todo.is_empty() && later_todo.is_empty() {
        return ready;
    }

    let queued = visible_todo.len() + later_todo.len();
    {
        let mut guard = ICON_QUEUE.lock().unwrap_or_else(|error| error.into_inner());
        let queues = guard.get_or_insert_with(IconQueues::default);
        for raw in visible_todo {
            // 之前作为预取排进队的，现在滚到眼前了：从后面挪到前面。
            queues.ahead.retain(|(_, path)| *path != raw);
            queues.visible.push_back((app.clone(), raw));
        }
        for raw in later_todo {
            queues.ahead.push_back((app.clone(), raw));
        }
    }
    let wake = icon_wake();
    for _ in 0..queued {
        let _ = wake.send(());
    }

    ready
}

/// 拖到文件对话框上的那些项，应该把对话框带到哪个文件夹。
///
/// 拖的是文件夹就进它自己（和资源管理器一致），是文件就进它所在的目录。
fn drop_folder(paths: &[PathBuf]) -> Option<PathBuf> {
    let first = paths.first()?;
    if first.is_dir() {
        return Some(first.clone());
    }
    first.parent().map(Path::to_path_buf)
}

/// 面板里按住一个条目拖出去：交给 OLE，资源管理器 / 浏览器都认。
///
/// `DoDragDrop` 必须留在主线程上：它靠 `SetCapture` 拿鼠标，而只有前台线程拿得到，
/// 换到别的线程上松手时那段模态循环收不到消息，会一直挂着不返回。
/// 代价是拖拽期间主线程不理 WebView2 的消息——`hbicon://` 的图片请求和取图标的命令
/// 都排着队。所以那期间才显示的缩略图得提前备在渲染进程里（前端的 `warmPreview`）。
#[tauri::command]
pub(super) fn launcher_begin_drag(paths: Vec<String>, app: AppHandle) -> Result<u32, String> {
    let targets: Vec<PathBuf> = paths
        .iter()
        .map(PathBuf::from)
        .filter(|path| path.exists())
        .collect();
    if targets.is_empty() {
        log::warn!("launcher: drag targets all missing: {paths:?}");
        return Err("文件已经不在了".to_string());
    }
    log::info!("launcher: drag requested for {} item(s)", targets.len());
    run_file_drag(&app, "launcher", &targets)
}

/// 拖拽本体：建数据对象 → OLE 模态循环 → 松手时把落点交回界面。
///
/// `label` 是发起拖拽的窗口（快捷面板或某个桌面格子）：框选判断、客户区坐标
/// 和事件都按它来，事件名前缀也是 `launcher-*` / `fence-*`。
fn run_file_drag(app: &AppHandle, label: &str, targets: &[PathBuf]) -> Result<u32, String> {
    let prefix = if label == "launcher" { "launcher" } else { "fence" };
    // 面板在屏幕上的位置：松手时用它判断「还在面板里」。
    let frame = app.get_webview_window(label).and_then(|window| {
        let position = window.outer_position().ok()?;
        let size = window.inner_size().ok()?;
        Some((position.x, position.y, size.width as i32, size.height as i32))
    });

    // 拖拽期间轮询光标：面板自己的拖放目标收不到 OLE 事件，只能自己看光标在哪。
    // 坐标要换成面板的客户区坐标——页面里的 `window.screenX/screenY` 在窗口
    // 挪过位置以后不更新，交给前端去减会整体偏掉（拖着文件指哪都不亮）。
    let hwnd = app
        .get_webview_window(label)
        .and_then(|window| window.hwnd().ok())
        .map(|handle| handle.0 as isize);
    let stop = Arc::new(AtomicBool::new(false));
    let pos_event = format!("{prefix}-drag-pos");
    let drop_event = format!("{prefix}-drag-drop");
    let poller = {
        let app = app.clone();
        let stop = stop.clone();
        let pos_event = pos_event.clone();
        let label = label.to_string();
        thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let (x, y) = hexbench_core::sys::cursor_position();
                let (x, y) = match hwnd {
                    Some(hwnd) => hexbench_core::sys::screen_to_client(hwnd, x, y),
                    None => (x, y),
                };
                let _ = app.emit_to(
                    label.as_str(),
                    pos_event.as_str(),
                    serde_json::json!({ "x": x, "y": y }),
                );
                thread::sleep(Duration::from_millis(25));
            }
        })
    };

    hexbench_core::drop_target::set_drag_source(hwnd.unwrap_or(-1));
    let result = hexbench_core::sys::start_file_drag(targets);
    hexbench_core::drop_target::clear_drag_source();

    stop.store(true, Ordering::SeqCst);
    let _ = poller.join();

    // 松手时如果还在面板里、而且左键已经松开（不是 Esc 取消），就把落点交给界面：
    // 落在文件夹上 = 移进去，落在空白 = 放进当前目录。
    // DoDragDrop 返回 0 表示这次拖拽被取消了（Esc、或者落点不接受），
    // 这时即使光标还在面板上也不能再移文件。
    let effect = result.as_ref().copied().unwrap_or(0);
    if effect != 0 && !hexbench_core::sys::left_button_down() {
        if let Some((left, top, width, height)) = frame {
            let (x, y) = hexbench_core::sys::cursor_position();
            // A pinned note or another application can cover the same rectangle.
            if x >= left
                && y >= top
                && x < left + width
                && y < top + height
                && hwnd.is_some_and(|owner| {
                    hexbench_core::sys::top_window_at(x, y).is_some_and(|hit| hit as isize == owner)
                })
            {
                // OLE 退出时焦点可能停在顶层 HWND。只修复面板内部投递，
                // 不激活窗口，不从资源管理器或便签抢回焦点。
                if label == "launcher" {
                    if let Some(owner) = hwnd {
                        if hexbench_core::sys::foreground_window() == owner {
                            hexbench_core::sys::focus_webview(owner);
                        }
                    }
                }
                let (x, y) = match hwnd {
                    Some(hwnd) => hexbench_core::sys::screen_to_client(hwnd, x, y),
                    None => (x, y),
                };
                let list: Vec<String> = targets
                    .iter()
                    .map(|path| path.to_string_lossy().to_string())
                    .collect();
                let _ = app.emit_to(
                    label,
                    drop_event.as_str(),
                    serde_json::json!({ "x": x, "y": y, "paths": list, "copy": effect == 1 }),
                );
            } else if let Some(folder) = drop_folder(targets) {
                // 落在别的窗口上：如果那是「打开 / 保存」对话框，就把它带到文件所在的
                // 文件夹——Windows 自己收到文件拖放什么也不做，连目录都不切。
                // 判断和打字都放后台：主线程刚从 DoDragDrop 里出来，不能再跟别的窗口
                // 同步等消息（对方正忙着处理这次拖放）。
                thread::spawn(move || {
                    let Some(dialog) = hexbench_core::sys::file_dialog_at(x, y) else {
                        return;
                    };
                    log::info!(
                        "launcher: drop on file dialog, navigating to {}",
                        folder.display()
                    );
                    if let Err(error) = hexbench_core::sys::navigate_file_dialog(dialog, &folder) {
                        log::warn!("launcher: navigate dialog failed: {error}");
                    }
                });
            }
        }
    }

    match result {
        Ok(effect) => {
            log::info!("launcher: dragged out {} item(s) effect={effect}", targets.len());
            Ok(effect)
        }
        Err(error) => {
            log::warn!("launcher: drag failed: {error}");
            Err(error)
        }
    }
}
/// 撤销栈：记录最近能反悔的操作。
pub(super) enum UndoOp {
    /// 删进回收站的文件（撤销 = 从回收站还原）
    Trash(Vec<PathBuf>),
    /// 重命名：（新路径, 旧路径）
    Rename { path: PathBuf, previous: PathBuf },
    /// 移动：（新路径, 旧路径）成对
    Move(Vec<(PathBuf, PathBuf)>),
    /// 新建文件夹：（路径, 建的时候的创建时间，用来确认撤销时还是同一个）
    NewFolder {
        path: PathBuf,
        created: Option<std::time::SystemTime>,
    },
}

static UNDO_STACK: Mutex<Vec<UndoOp>> = Mutex::new(Vec::new());

pub(super) fn push_undo(op: UndoOp) {
    if let Ok(mut stack) = UNDO_STACK.lock() {
        stack.push(op);
        // 只留最近 30 步，够用又不占内存
        while stack.len() > 30 {
            stack.remove(0);
        }
    }
}

/// Ctrl+Z：撤销上一步。
#[tauri::command(async)]
pub(super) fn launcher_undo(app: AppHandle) -> Result<String, String> {
    let op = UNDO_STACK.lock().ok().and_then(|mut stack| stack.pop());
    let Some(op) = op else {
        return Err("没有可撤销的操作".to_string());
    };
    let message = match op {
        UndoOp::Trash(paths) => {
            let mut restored = 0usize;
            let mut last_error = String::new();
            for path in &paths {
                match hexbench_core::shell_ops::restore_trashed(path) {
                    Ok(()) => restored += 1,
                    Err(error) => last_error = error,
                }
            }
            if restored == 0 {
                return Err(last_error);
            }
            format!("已从回收站还原 {restored} 个文件")
        }
        UndoOp::Rename { path, previous } => {
            // Windows 的 rename 会直接覆盖目标：先确认改过名的那个还在、
            // 原来的位置已经腾出来了。否则可能把用户后来新建的同名文件盖掉。
            if !path.exists() {
                return Err("改过名的文件已经不在了".to_string());
            }
            if previous.exists() {
                return Err(format!("{} 已经有同名文件了", previous.display()));
            }
            std::fs::rename(&path, &previous).map_err(|error| error.to_string())?;
            format!("已还原名称：{}", previous.display())
        }
        UndoOp::Move(entries) => {
            let mut remaining = entries.into_iter();
            let mut moved = 0;
            while let Some((from, to)) = remaining.next() {
                if let Err(error) = hexbench_core::shell_ops::undo_move(&from, &to) {
                    // 不重试已还原的项。用户取消或遇到冲突时，剩余项留给下一次 Ctrl+Z。
                    let pending = std::iter::once((from, to)).chain(remaining).collect::<Vec<_>>();
                    let count = pending.len();
                    push_undo(UndoOp::Move(pending));
                    let _ = app.emit("launcher-changed", ());
                    return Err(format!("已移回 {moved} 项，剩余 {count} 项可重试。{error}"));
                }
                moved += 1;
            }
            format!("已移回 {moved} 项")
        }
        UndoOp::NewFolder { path, created } => {
            let meta = std::fs::metadata(&path).map_err(|_| "刚新建的文件夹已经不在了".to_string())?;
            if !meta.is_dir() {
                return Err("这个位置已经不是文件夹了".to_string());
            }
            // 同名文件夹可能已经被删掉又建了一个：创建时间对不上就别动它。
            if let (Some(before), Ok(now)) = (created, meta.created()) {
                if before != now {
                    return Err("这个位置现在换成了另一个文件夹".to_string());
                }
            }
            // 建完之后又往里面放了东西：撤销新建不该顺带把内容也删掉。
            let empty = std::fs::read_dir(&path)
                .map(|mut entries| entries.next().is_none())
                .unwrap_or(false);
            if !empty {
                return Err("文件夹里已经有东西了，确认后再手动删除".to_string());
            }
            hexbench_core::shell_ops::trash(&[path]).map_err(|error| error.to_string())?;
            "已删除刚新建的文件夹".to_string()
        }
    };
    let _ = app.emit("launcher-changed", ());
    log::info!("undo: {message}");
    Ok(message)
}
/// 删除到回收站（系统会弹确认框）。
#[tauri::command(async)]
pub(super) fn launcher_trash(paths: Vec<String>, app: AppHandle) -> Result<usize, String> {
    log::info!("trash: {} items", paths.len());
    // 多选里可能混着刚被别处删掉 / 移走的路径：跳过它们，别让一个失效的
    // 条目把整组操作顶掉（IFileOperation 只要有一项建不出来就整批不做）。
    let total = paths.len();
    let targets: Vec<PathBuf> = paths
        .into_iter()
        .map(PathBuf::from)
        // symlink_metadata：断掉的快捷方式 / 链接本身也算存在，得能删掉。
        .filter(|path| std::fs::symlink_metadata(path).is_ok())
        .collect();
    if targets.is_empty() {
        log::warn!("trash: nothing to delete, all {total} path(s) are gone");
        return Err("文件已经不在了".to_string());
    }
    if targets.len() < total {
        log::warn!("trash: skipped {} of {total} gone path(s)", total - targets.len());
    }
    let removed = hexbench_core::shell_ops::trash(&targets)?;
    if removed > 0 {
        push_undo(UndoOp::Trash(targets));
        // 别的窗口 / 面板的钉住文件夹列表也要知道目录变了。
        let _ = app.emit("launcher-changed", ());
    }
    Ok(removed)
}

/// 把选中项放上剪贴板（cut=true 表示剪切）。
#[tauri::command]
pub(super) fn launcher_clipboard_copy(paths: Vec<String>, cut: bool) -> Result<(), String> {
    log::info!("clipboard: copy {} items cut={cut}", paths.len());
    // 同上：失效的路径不放进剪贴板，剩下的照常复制。
    let targets: Vec<PathBuf> = paths
        .into_iter()
        .map(PathBuf::from)
        .filter(|path| std::fs::symlink_metadata(path).is_ok())
        .collect();
    if targets.is_empty() {
        return Err("文件已经不在了".to_string());
    }
    hexbench_core::shell_ops::clipboard_set_files(&targets, cut)
}

/// 粘贴剪贴板里的文件到目标目录。
#[tauri::command(async)]
pub(super) fn launcher_paste(dest: String, app: AppHandle) -> Result<usize, String> {
    log::info!("clipboard: paste into {dest}");
    let pasted = hexbench_core::shell_ops::paste_into(&PathBuf::from(dest))?;
    if pasted > 0 {
        let _ = app.emit("launcher-changed", ());
    }
    Ok(pasted)
}
/// 面板菜单里调起的 Shell 命令（压缩、复制、发送到…）跑完之前，别因为前台被
/// 它的进度窗口拿走就收起面板。
///
/// 值为「至少要守到什么时候」（毫秒时间戳）。这些命令都是异步的：
/// `InvokeCommand` 立刻返回，进度窗口过一会儿才出现；目标目录还在变就说明活儿
/// 没干完，截止时间顺延。
static SHELL_OP_UNTIL: AtomicU64 = AtomicU64::new(0);
/// 已经有线程在等这次命令结束、准备收面板了，别重复起。
static SHELL_OP_WATCHING: AtomicBool = AtomicBool::new(false);

const SHELL_OP_GRACE_MS: u64 = 2500;

pub(super) fn shell_op_active() -> bool {
    now_millis() < SHELL_OP_UNTIL.load(Ordering::Relaxed)
}

/// 目录的「动静」：条目数、最新修改时间、总大小。压缩 / 复制这类操作会持续改它。
///
/// 只看前 4000 项：这是给「命令还在不在跑」用的粗略信号，不是清单，
/// 大目录每 250ms 全量 stat 一遍不值得。
fn dir_activity(path: &std::path::Path) -> (usize, u128, u64) {
    let mut count = 0usize;
    let mut newest = 0u128;
    let mut total = 0u64;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            if count >= 4000 {
                break;
            }
            count += 1;
            if let Ok(meta) = entry.metadata() {
                total = total.saturating_add(meta.len());
                if let Ok(modified) = meta.modified() {
                    if let Ok(delta) = modified.duration_since(std::time::UNIX_EPOCH) {
                        newest = newest.max(delta.as_millis());
                    }
                }
            }
        }
    }
    (count, newest, total)
}

/// 记下「刚从面板菜单发了一条 Shell 命令」，并盯住目录给它续期。
fn watch_shell_op(dir: PathBuf) {
    SHELL_OP_UNTIL.store(now_millis() + SHELL_OP_GRACE_MS, Ordering::Relaxed);
    thread::spawn(move || {
        let mut last = dir_activity(&dir);
        let mut idle = 0;
        // 最多盯 5 分钟：真有超长的活儿，用户自己点回来也不会被收。
        for _ in 0..1200 {
            thread::sleep(Duration::from_millis(250));
            let now = dir_activity(&dir);
            if now != last {
                last = now;
                idle = 0;
                SHELL_OP_UNTIL.store(now_millis() + SHELL_OP_GRACE_MS, Ordering::Relaxed);
            } else {
                idle += 1;
                if idle >= 10 {
                    break;
                }
            }
        }
    });
}

/// Shell 命令期间没收面板：命令结束、前台也不再是它了，再补一次「该收了」。
pub(super) fn hide_after_shell_op(app: AppHandle) {
    if SHELL_OP_WATCHING.swap(true, Ordering::Relaxed) {
        return;
    }
    thread::spawn(move || {
        while shell_op_active() {
            thread::sleep(Duration::from_millis(250));
            let visible = app
                .get_webview_window("launcher")
                .map(|window| panel_visible(&window).unwrap_or(false))
                .unwrap_or(false);
            if !visible {
                SHELL_OP_WATCHING.store(false, Ordering::Relaxed);
                return;
            }
        }
        SHELL_OP_WATCHING.store(false, Ordering::Relaxed);
        // 命令刚结束那一会儿前台可能还在切换，稍等一下再看。
        thread::sleep(Duration::from_millis(400));
        if shell_op_active() || hexbench_core::sys::foreground_is_current_process() {
            return;
        }
        if let Some(window) = app.get_webview_window("launcher") {
            if panel_visible(&window) == Some(true) {
                let handle = app.clone();
                let _ = app.run_on_main_thread(move || {
                    hide_launcher(&handle, "focus-lost (shell done)");
                });
            }
        }
    });
}
/// 文件夹空白处的原生右键菜单（新建 / 粘贴 / 属性 / 刷新）。
#[tauri::command]
pub(super) fn launcher_background_menu(
    path: String,
    window: tauri::WebviewWindow,
    app: AppHandle,
) -> Result<(), String> {
    log::info!("bg menu: invoked for {path}");
    let dir = PathBuf::from(&path);
    if !dir.is_dir() {
        return Err("目录已经不在了".to_string());
    }
    let (x, y) = hexbench_core::sys::cursor_position();
    // 菜单挂在调用它的窗口上：快捷面板和桌面格子共用一个命令。
    let owner = window.hwnd().ok().map(|hwnd| hwnd.0 as isize).unwrap_or(0);
    // 剪贴板里有文件时才让「粘贴」可用
    let can_paste = hexbench_core::shell_ops::clipboard_has_pasteable();
    LAUNCHER_MENU_OPEN.store(true, Ordering::Relaxed);
    let result = hexbench_core::sys::show_folder_background_menu(&dir, x, y, owner, can_paste);
    LAUNCHER_MENU_OPEN.store(false, Ordering::Relaxed);
    // 「新建」是我们自己实现的，同步建好就直接刷新并进改名——资源管理器的手感。
    let choice = result.as_ref().ok().and_then(|value| *value);
    match choice {
        Some("paste") => {
            if let Err(error) = hexbench_core::shell_ops::paste_into(&dir) {
                log::warn!("background menu: paste failed: {error}");
            }
        }
        Some("new-folder") | Some("new-text") => {
            let created = if choice == Some("new-folder") {
                hexbench_core::sys::create_folder(&dir, "新建文件夹")
            } else {
                hexbench_core::sys::create_text_file(&dir, "新建文本文档")
            };
            return match created {
                Ok(path) => {
                    let _ = app.emit("launcher-changed", ());
                    let _ = app.emit("launcher-rename", path.to_string_lossy().to_string());
                    Ok(())
                }
                Err(error) => Err(error),
            };
        }
        _ => {}
    }

    // Explorer 的「新建 ▸ 文件夹」是先建出来再进入重命名的异步操作：
    // 菜单一关就刷新往往太早，新条目还没落盘。这里轮询几秒，
    // 目录一变就通知面板刷新；就算没变，最后也补一次。
    let watch_dir = dir.clone();
    let handle = app.clone();
    thread::spawn(move || {
        let snapshot = |path: &std::path::Path| -> (usize, u128) {
            let mut count = 0usize;
            let mut newest = 0u128;
            if let Ok(entries) = std::fs::read_dir(path) {
                for entry in entries.flatten() {
                    count += 1;
                    if let Ok(meta) = entry.metadata() {
                        if let Ok(modified) = meta.modified() {
                            if let Ok(delta) = modified.duration_since(std::time::UNIX_EPOCH) {
                                newest = newest.max(delta.as_millis());
                            }
                        }
                    }
                }
            }
            (count, newest)
        };
        let before = snapshot(&watch_dir);
        for _ in 0..15 {
            thread::sleep(Duration::from_millis(200));
            if snapshot(&watch_dir) != before {
                let _ = handle.emit("launcher-changed", ());
                return;
            }
        }
        let _ = handle.emit("launcher-changed", ());
    });

    result.map(|_| ())
}
/// 面板里右键：系统原生菜单 + 自己补的重命名。
///
/// `paths` 是多选时的整组文件，菜单里的剪切 / 复制 / 删除会一起作用到这一组；
/// 第一项必须是右键点中的那个（其它目录的条目会被后端过滤掉）。
///
/// 返回 `"rename"` 表示用户选了重命名（改名要用户输入，交给界面做），
/// `"deleted"` 表示删到回收站了，`None` 表示没选或执行了系统命令。
#[tauri::command]
pub(super) fn launcher_context_menu(
    paths: Vec<String>,
    window: tauri::WebviewWindow,
    app: AppHandle,
) -> Result<Option<String>, String> {
    let targets: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
    let Some(target) = targets.first().cloned() else {
        return Err("没有选中文件".to_string());
    };
    if !target.exists() {
        log::warn!(
            "launcher: context menu skipped, file is gone: {}",
            target.display()
        );
        return Err("文件已经不在了".to_string());
    }
    let (x, y) = hexbench_core::sys::cursor_position();
    let owner = window.hwnd().ok().map(|hwnd| hwnd.0 as isize).unwrap_or(0);
    log::info!("launcher: context menu for {} item(s) at {x},{y}", targets.len());
    LAUNCHER_MENU_OPEN.store(true, Ordering::Relaxed);
    let result = hexbench_core::sys::show_shell_context_menu_for(&targets, x, y, owner, || {
        // 先把「命令可能还在跑」的标记戴上：InvokeCommand 本身就可能等进度
        // 窗口，这段时间主线程已经会收到失焦了。菜单里选的可能不是系统命令
        // （改名），那也最多多守几秒。
        SHELL_OP_UNTIL.store(now_millis() + SHELL_OP_GRACE_MS, Ordering::Relaxed);
    });
    LAUNCHER_MENU_OPEN.store(false, Ordering::Relaxed);
    match result {
        Ok(choice) => {
            // 菜单关掉之后窗口不一定还拿着键盘焦点；要改名就必须先把焦点抢回来，
            // 否则输入框看得见却收不到按键。

            let _ = app.emit("launcher-changed", ());
            match choice {
                Some("shell") => {
                    // 系统命令（压缩 / 复制 / 发送到…）大多还在后台跑，会弹自己的
                    // 进度窗口：这段时间别把面板收起，否则用户刚点的东西看不到了。
                    if let Some(dir) = target.parent() {
                        watch_shell_op(dir.to_path_buf());
                    }
                    // 菜单开着时收到的失焦会被忽略，那一刻面板就已经不在前台了；
                    // 之后不一定再有失焦事件，所以这里直接把「活儿干完再收」排上。
                    hide_after_shell_op(app.clone());
                    Ok(None)
                }
                other => Ok(other.map(|value| value.to_string())),
            }
        }
        Err(error) => {
            log::warn!("launcher: context menu failed: {error}");
            Err(error)
        }
    }
}

/// 在面板里给文件改名（同一目录内）。
#[tauri::command(async)]
pub(super) fn launcher_rename(path: String, name: String, app: AppHandle) -> Result<String, String> {
    log::info!("launcher: rename {path} -> {name}");
    let target = PathBuf::from(&path);
    let renamed = match hexbench_core::sys::rename_path(&target, &name) {
        Ok(value) => value,
        Err(error) => {
            log::warn!("launcher: rename failed: {error}");
            return Err(error);
        }
    };
    push_undo(UndoOp::Rename {
        path: renamed.clone(),
        previous: target.clone(),
    });
    let _ = app.emit("launcher-changed", ());
    Ok(renamed.to_string_lossy().to_string())
}
/// 设置页「缓存」：每一项缓存的占用。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CacheInfo {
    pub(super) key: String,
    pub(super) label: String,
    pub(super) hint: String,
    pub(super) path: String,
    pub(super) bytes: u64,
    pub(super) files: usize,
}

#[tauri::command(async)]
pub(super) fn cache_stats() -> Vec<CacheInfo> {
    let mut list = Vec::new();
    if let Some(dir) = hexbench_core::icons::cache_dir() {
        let (bytes, files) = hexbench_core::icons::cache_usage();
        list.push(CacheInfo {
            key: "thumbs".to_string(),
            label: "缩略图缓存".to_string(),
            hint: "面板里的文件缩略图和图标。删掉不影响使用，下次打开时会重新生成。".to_string(),
            path: dir.to_string_lossy().to_string(),
            bytes,
            files,
        });
    }
    list
}

/// 清空所有缓存，返回释放的字节数。
#[tauri::command(async)]
pub(super) fn cache_clear(app: AppHandle) -> Result<u64, String> {
    let freed = hexbench_core::icons::clear_cache();
    log::info!("cache: cleared {freed} bytes");
    let _ = app.emit("launcher-changed", ());
    Ok(freed)
}
/// 使用频率表：第一次用到时从盘上读，之后常驻内存。
static USAGE: Mutex<Option<hexbench_core::usage::UsageData>> = Mutex::new(None);

/// 拿使用频率表做点什么（读计数 / 记一次打开）。第一次调用时才读盘。
fn with_usage<R>(app: &AppHandle, work: impl FnOnce(&mut hexbench_core::usage::UsageData) -> R) -> R {
    let path = hexbench_core::usage::file_of(&app.state::<AppState>().config_path);
    let mut guard = USAGE.lock().unwrap_or_else(|poison| poison.into_inner());
    let data = guard.get_or_insert_with(|| hexbench_core::usage::load(&path));
    work(data)
}

/// 打开成功后记一次：面板里「使用频率」排序就是按它来的。
fn record_use(app: &AppHandle, path: &str) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    let file = hexbench_core::usage::file_of(&app.state::<AppState>().config_path);
    let result = with_usage(app, |data| {
        data.record(path, now);
        data.trim();
        hexbench_core::usage::save(&file, data)
    });
    if let Err(error) = result {
        log::warn!("usage: 写不进 {}（{error}）", file.display());
    }
}

/// 面板要的「每个文件打开过几次」，路径和列表里的写法一致。
#[tauri::command]
pub(super) fn launcher_usage(app: AppHandle) -> std::collections::HashMap<String, u32> {
    with_usage(&app, |data| {
        data.items
            .iter()
            .map(|(path, usage)| (path.clone(), usage.count))
            .collect()
    })
}
/// 面板里双击：交给系统默认程序。
#[tauri::command]
pub(super) fn launcher_open(path: String, app: AppHandle) -> Result<(), String> {
    hexbench_core::sys::open_path(PathBuf::from(&path).as_path())?;
    record_use(&app, &path);
    Ok(())
}
/// 选一个文件夹作为面板的文件区。
/// 选文件夹。`target` 为 `"root"` 时设置启动器根目录，否则设置文件区。
#[tauri::command]
pub(super) fn launcher_pick_folder(target: String, app: AppHandle) {
    use tauri_plugin_dialog::DialogExt;
    let handle = app.clone();
    let is_root = target == "root";
    app.dialog().file().pick_folder(move |picked| {
        let Some(picked) = picked else {
            return;
        };
        let Some(path) = picked.as_path() else {
            return;
        };
        let folder = path.to_string_lossy().to_string();
        let state = handle.state::<AppState>();
        {
            let mut shared = state
                .shared
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if is_root {
                shared.config.launcher.root = folder.clone();
            } else if !shared.config.launcher.folders.contains(&folder) {
                shared.config.launcher.folders.push(folder.clone());
            }
        }
        if let Err(error) = state.persist_current() {
            log::warn!("launcher: save folder failed: {error}");
            return;
        }
        log::info!("launcher: folder set to {folder}");
        // 选文件夹时面板会失焦收起，选完再把它叫回来，别让用户以为操作丢了。
        if let Some(window) = handle.get_webview_window("launcher") {
            reveal_launcher(&window, launcher_appearance(&handle));
        }
        let _ = handle.emit("launcher-changed", ());
    });
}

#[tauri::command]
pub(super) fn launcher_clear_folder(app: AppHandle, state: State<'_, AppState>) {
    {
        let mut shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        shared.config.launcher.folders.clear();
    }
    let _ = state.persist_current();
    let _ = app.emit("launcher-changed", ());
}

/// 保存「常用文件夹」的完整列表（增删和拖动排序都走这里）。
#[tauri::command]
pub(super) fn launcher_save_folders(folders: Vec<String>, app: AppHandle, state: State<'_, AppState>) {
    {
        let mut shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let cleaned: Vec<String> = folders
            .into_iter()
            .map(|entry| entry.trim().to_string())
            .filter(|entry| !entry.is_empty())
            .collect();
        if shared.config.launcher.folders == cleaned {
            return;
        }
        shared.config.launcher.folders = cleaned;
    }
    if let Err(error) = state.persist_current() {
        log::warn!("launcher: save folders failed: {error}");
        return;
    }
    let _ = app.emit("launcher-changed", ());
}

/// 保存分类的显示顺序（设置页拖动排序）。
#[tauri::command]
pub(super) fn launcher_save_category_order(order: Vec<String>, app: AppHandle, state: State<'_, AppState>) {
    {
        let mut shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if shared.config.launcher.category_order == order {
            return;
        }
        shared.config.launcher.category_order = order;
    }
    if let Err(error) = state.persist_current() {
        log::warn!("launcher: save category order failed: {error}");
        return;
    }
    let _ = app.emit("launcher-changed", ());
}
