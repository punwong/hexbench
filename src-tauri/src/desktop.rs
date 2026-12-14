use super::directory::open_settings;
use super::launcher_window::now_millis;
use super::native_fences::{NATIVE_FENCES, native_host, native_sync, ui_uses_dark_theme};
use super::profiles::sync_display_profile;
use super::snap_guides::{fence_persist_geometry, fence_snap_setup, guides_clear, guides_update};
use super::*;

// ---------- 桌面格子 ----------
//
// 每格一个独立的无边框窗口，锚在桌面图标宿主（SHELLDLL_DefView）正上方、
// 普通窗口之下（做法参考 PecoFence：不 re-parent，只插 z-order 然后看门狗盯着）。
// 窗口建在一个长期存活的 worker 线程上：WebView2 在 UI 线程建会重入消息循环，
// 而且拖放目标必须挂在建窗的线程上（见 build_launcher 的注释）。
//
// 几何两份：按显示器工作区归一化的 `x/y/w/h`（分辨率 / DPI / 任务栏变化后按比例
// 恢复），以及上次的物理矩形（显示器找不到时兜底）。`h` 永远是展开高度，卷起只是
// 把窗口实际高度收到标题条。

/// 最小尺寸（逻辑像素）。
const FENCE_MIN_W_LOGICAL: f64 = 240.0;
const FENCE_MIN_H_LOGICAL: f64 = 160.0;
/// 格子数量软上限。
const FENCE_MAX: usize = 8;

static FENCE_SEQ: AtomicU64 = AtomicU64::new(1);
/// 命令改完配置后踢一下管理器，不用等下一轮 1s 轮询。
static FENCE_WAKE: Mutex<Option<std::sync::mpsc::Sender<()>>> = Mutex::new(None);

/// 收纳盒的幕后目录放在「文档」下：用户看得见、能备份，清理软件也不会
/// 当成缓存删掉（放 %LOCALAPPDATA% 里迟早会丢用户文件）。
fn fence_store_root() -> Result<PathBuf, String> {
    let base = hexbench_core::sys::documents_dir()
        .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
        .ok_or("找不到用户目录")?;
    Ok(base.join("HexBench 收纳"))
}

/// 目录名里不能出现的字符换成 `_`。标题之后随时能改，目录建好就不再动。
fn sanitize_dir_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if "\\/:*?\"<>|".contains(c) || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.').trim();
    if trimmed.is_empty() {
        "收纳盒".to_string()
    } else {
        trimmed.chars().take(48).collect()
    }
}

/// `child` 是否在 `root` 里面（含 root 自己）。规则引擎用它跳过盒子自己
/// 和所有幕后目录，避免「收进去又被当成新文件收一次」。
pub(super) fn is_under_path(child: &Path, root: &Path) -> bool {
    let child = child.to_string_lossy().replace('\\', "/").to_lowercase();
    let root = root.to_string_lossy().replace('\\', "/").to_lowercase();
    let root = root.trim_end_matches('/');
    !root.is_empty() && (child == root || child.starts_with(&format!("{root}/")))
}

pub(super) fn desktop_snapshot(app: &AppHandle) -> DesktopSettings {
    app.state::<AppState>()
        .shared
        .lock()
        .unwrap()
        .config
        .desktop
        .clone()
}

pub(super) fn wake_fence_manager() {
    if let Ok(slot) = FENCE_WAKE.lock() {
        if let Some(tx) = slot.as_ref() {
            let _ = tx.send(());
        }
    }
}

/// 改完 `desktop` 之后统一落盘：写配置、通知设置页、叫醒管理器。
pub(super) fn save_fence_config(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    state.persist_current().map_err(|error| error.to_string())?;
    let _ = app.emit("config-changed", ());
    wake_fence_manager();
    Ok(())
}

fn fence_work_area(fence: &FenceSettings) -> Option<Rect> {
    let monitors = hexbench_core::sys::enumerate_monitors();
    if let Some(monitor) = monitors
        .iter()
        .find(|monitor| !fence.monitor.is_empty() && monitor.device == fence.monitor)
    {
        return Some(monitor.work);
    }
    // 记下的显示器不在了（拔掉副屏）：按上次的物理位置找最近的显示器。
    let center_x = fence.pixel_x + fence.pixel_w / 2;
    let center_y = fence.pixel_y + fence.pixel_h / 2;
    if let Some(monitor) = hexbench_core::sys::monitor_at(center_x, center_y) {
        return Some(monitor.work);
    }
    monitors.first().map(|monitor| monitor.work)
}

/// 展开状态下的物理外框。
pub(super) fn fence_expanded_rect(fence: &FenceSettings) -> Rect {
    if fence.has_valid_geometry() {
        if let Some(work) = fence_work_area(fence) {
            if work.width() > 0 && work.height() > 0 {
                let width = (fence.w * work.width() as f64).round() as i32;
                let height = (fence.h * work.height() as f64).round() as i32;
                let left = work.left + (fence.x * work.width() as f64).round() as i32;
                let top = work.top + (fence.y * work.height() as f64).round() as i32;
                return Rect::new(left, top, left + width.max(1), top + height.max(1));
            }
        }
    }
    let width = fence.pixel_w.max(320);
    let height = fence.pixel_h.max(200);
    let (left, top) = hexbench_core::sys::clamp_to_work_area(fence.pixel_x, fence.pixel_y, width, height);
    Rect::new(left, top, left + width, top + height)
}

/// 让实际窗口和配置对上：开关关了 / 隐藏 / 删除的收起，其余的原样留着。
pub(super) fn apply_fence_windows(app: &AppHandle) {
    let desktop = desktop_snapshot(app);
    let desired: Vec<FenceSettings> = if desktop.enabled {
        desktop
            .fences
            .iter()
            .filter(|fence| fence.visible)
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    // 原生宿主起不来（没有 D3D11 / 合成器）时桌面只能空着，日志里说清楚。
    // 没有任何可见格子时只通知已有宿主清屏，不为它初始化 GPU 或鼠标钩子。
    if desired.is_empty() {
        if let Some(host) = NATIVE_FENCES.lock().ok().and_then(|slot| slot.clone()) {
            native_sync(app, &desktop, &desired, &host);
        }
        return;
    }
    let Some(host) = native_host(app) else {
        log::warn!("fence: 原生渲染不可用");
        return;
    };
    native_sync(app, &desktop, &desired, &host);
    // 建窗时用默认值，这里补上用户当前的手势设置。
    host.set_gestures(
        app.state::<AppState>()
            .shared
            .lock()
            .unwrap()
            .config
            .launcher
            .gestures
            .clone(),
    );
}

/// 管理器关心的变化：开关、增删、显隐、卷起、几何。内容（标题 / 路径 / 排序）
/// 由页面自己听 `config-changed` 刷新，不必重建窗口；原生层没有页面，
/// 所以把会影响画面的项也放进签名，变了就重新推一帧。
fn fence_signature(app: &AppHandle, desktop: &DesktopSettings) -> String {
    let mut signature = format!(
        "{}:{}:{}:{}",
        if desktop.enabled { '1' } else { '0' },
        desktop.opacity,
        desktop.frosted,
        if ui_uses_dark_theme(app) { 'D' } else { 'L' }
    );
    for fence in &desktop.fences {
        signature.push_str(&format!(
            "|{}:{}:{}:{}:{}:{:.5}:{:.5}:{:.5}:{:.5}:{}:{}:{}:{}:{}",
            fence.id,
            fence.visible,
            fence.rolled,
            fence.monitor,
            fence.title,
            fence.x,
            fence.y,
            fence.w,
            fence.h,
            fence.zoom,
            fence.sort_key,
            fence.sort_dir,
            if fence.locked { 'L' } else { '-' },
            fence.view
        ));
    }
    signature
}

/// Win+D 会把桌面窗口压到下面 / 最小化；Explorer 重启后 z-order 也会乱。
/// 每秒比一次，顺序正确时什么都不做。
/// 前台窗口的类名，日志里说明是谁把桌面抬起来 / 落回去的。
fn describe_foreground() -> String {
    let class = hexbench_core::sys::window_class_name(hexbench_core::sys::foreground_root());
    if class.is_empty() {
        "无".to_string()
    } else {
        class
    }
}

fn fence_watchdog(_app: &AppHandle, desktop: &DesktopSettings, show_desktop: &mut bool) {
    // 双击桌面收起了格子：这一轮什么都别做，否则一秒内又被「捞」回来。
    if FENCES_RESTING.load(Ordering::SeqCst) {
        return;
    }
    let hwnds: Vec<isize> = NATIVE_FENCES
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().map(|host| host.hwnds()))
        .unwrap_or_default();

    // Win+D / 「显示桌面」不是把窗口最小化，而是资源管理器把桌面窗口
    // （24H2 之后的 `Progman`，更早的 `WorkerW`）抬到所有窗口上面并拿走
    // 前台——格子被压在它下面。判据和参考实现 PecoFence 一致：格子确实掉到
    // 桌面宿主下面，并且前台是 shell 自己的窗口（桌面、任务栏、桌面右键菜单）。
    // 只看类名不够，别的程序也能注册 WorkerW，所以比的是 Explorer 的进程。
    // 抬桌面和换前台之间还有极短的空档，这期间宿主已经在所有普通窗口前面了，
    // 也算「显示桌面」——漏掉这一拍，格子会被拉回桌面上面，之后再也认不出来。
    // 「保持可见」照常把格子插回桌面上方；关掉这一项就让它待在后面——被盖住
    // 即「跟着桌面一起藏起来」。别的程序回到前台后桌面落回底层，格子自然又
    // 露出来，不需要单独记一个「结束」时刻。
    let covering = hwnds.iter().copied().any(hexbench_core::sys::behind_desktop)
        && (hexbench_core::sys::foreground_is_shell() || hexbench_core::sys::desktop_raised_over_windows());
    if covering != *show_desktop {
        *show_desktop = covering;
        if covering {
            log::info!(
                "fence: 桌面盖住格子（{}，前台 {}）",
                if desktop.keep_on_show_desktop {
                    "保持可见"
                } else {
                    "跟随桌面隐藏"
                },
                describe_foreground()
            );
        } else {
            log::info!("fence: 桌面不再盖住格子（前台 {}）", describe_foreground());
        }
    }
    if covering && !desktop.keep_on_show_desktop {
        // 桌面还盖在格子上：什么都不做。下面那套重新锚定会把格子拉回桌面上方，
        // 那正是不该发生的事。
        return;
    }

    for (index, hwnd) in hwnds.iter().copied().enumerate() {
        if hexbench_core::sys::minimized(hwnd) || !hexbench_core::sys::window_visible(hwnd) {
            if desktop.keep_on_show_desktop {
                hexbench_core::sys::restore_window(hwnd);
            }
            continue;
        }
        // 两种不对的 z-order 都要拉回来：被桌面盖住（Win+D），以及反过来
        // 浮在普通窗口上面（置顶，或者和桌面之间夹了别的窗口）。
        let siblings: Vec<isize> = hwnds
            .iter()
            .copied()
            .enumerate()
            .filter(|(other, _)| *other != index)
            .map(|(_, other)| other)
            .collect();
        if hexbench_core::sys::behind_desktop(hwnd)
            || hexbench_core::sys::floats_above_windows(hwnd, &siblings)
        {
            hexbench_core::sys::anchor_above_desktop(hwnd);
        }
    }
}

/// 显示器拓扑 / 分辨率 / 任务栏高度：变了就按归一化坐标重新落位。
fn monitor_signature() -> String {
    let mut monitors = hexbench_core::sys::enumerate_monitors();
    monitors.sort_by(|a, b| a.device.cmp(&b.device));
    monitors
        .iter()
        .map(|monitor| {
            format!(
                "{}:{},{},{}x{}",
                monitor.device,
                monitor.work.left,
                monitor.work.top,
                monitor.work.width(),
                monitor.work.height()
            )
        })
        .collect::<Vec<_>>()
        .join("|")
}

pub(super) fn spawn_fence_manager(app: AppHandle) {
    thread::spawn(move || {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        if let Ok(mut slot) = FENCE_WAKE.lock() {
            *slot = Some(tx);
        }
        // 启动时别和主窗口抢：格子晚半秒出来没人注意，主界面卡一下很明显。
        thread::sleep(Duration::from_millis(900));
        apply_fence_windows(&app);
        let mut signature = fence_signature(&app, &desktop_snapshot(&app));
        let mut monitors = monitor_signature();
        // 启动时也过一遍：第一次跑就把当前这套屏幕记成第一套方案；之后每次启动
        // 如果屏幕组合和「当前方案」对不上，这里会切过去（或为它新建一套）。
        sync_display_profile(&app, &hexbench_core::sys::enumerate_monitors());
        // Win+D 是否还按着：跨轮询保持，不然每一秒都会「重新发现」一次。
        let mut show_desktop = false;
        loop {
            let _ = rx.recv_timeout(Duration::from_millis(1000));
            let desktop = desktop_snapshot(&app);
            let next = fence_signature(&app, &desktop);
            let next_monitors = monitor_signature();
            if next != signature || next_monitors != monitors {
                let monitors_changed = next_monitors != monitors;
                signature = next;
                monitors = next_monitors;
                if monitors_changed {
                    // 先按屏幕组合切方案，再按（可能刚换过的）配置排格子。
                    sync_display_profile(&app, &hexbench_core::sys::enumerate_monitors());
                }
                apply_fence_windows(&app);
            }
            if desktop.enabled {
                fence_watchdog(&app, &desktop, &mut show_desktop);
            }
        }
    });
}

/// 新格子的 id。`now_millis` 撞上（同一毫秒建两个）就再补一个序号。
fn fence_next_id(desktop: &DesktopSettings) -> String {
    let mut id = format!("f{:x}", now_millis());
    while desktop.fences.iter().any(|fence| fence.id == id) {
        id = format!(
            "f{:x}{:x}",
            now_millis(),
            FENCE_SEQ.fetch_add(1, Ordering::Relaxed)
        );
    }
    id
}

/// 在光标所在显示器上找个位置摆一格：同屏已有的依次往后错开，别叠在一起。
fn fence_place(
    desktop: &DesktopSettings,
    id: String,
    title: String,
    path: String,
    kind: FenceKind,
) -> Result<FenceSettings, String> {
    if desktop.fences.len() >= FENCE_MAX {
        return Err(format!("最多放 {FENCE_MAX} 个格子"));
    }
    let (cursor_x, cursor_y) = hexbench_core::sys::cursor_position();
    let monitor = hexbench_core::sys::monitor_at(cursor_x, cursor_y)
        .or_else(|| hexbench_core::sys::enumerate_monitors().into_iter().next())
        .ok_or("找不到显示器")?;
    let work = monitor.work;
    if work.width() <= 0 || work.height() <= 0 {
        return Err("显示器工作区无效".to_string());
    }
    let slot = desktop
        .fences
        .iter()
        .filter(|fence| fence.monitor == monitor.device)
        .count() as i32;
    let width = (work.width() as f64 * 0.30).clamp(360.0, 800.0) as i32;
    let height = (work.height() as f64 * 0.36).clamp(260.0, 720.0) as i32;
    let offset = (36 * slot).min((work.width() - width).max(0));
    let left = work.left + ((work.width() - width) as f64 * 0.18) as i32 + offset;
    let top = work.top + ((work.height() - height) as f64 * 0.14) as i32 + offset / 2;
    let (left, top) = hexbench_core::sys::clamp_to_work_area(left, top, width, height);

    let fence = FenceSettings {
        id,
        title,
        path,
        kind,
        monitor: monitor.device.clone(),
        x: ((left - work.left) as f64 / work.width() as f64).clamp(0.0, 1.0),
        y: ((top - work.top) as f64 / work.height() as f64).clamp(0.0, 1.0),
        w: (width as f64 / work.width() as f64).clamp(0.02, 1.0),
        h: (height as f64 / work.height() as f64).clamp(0.02, 1.0),
        pixel_x: left,
        pixel_y: top,
        pixel_w: width,
        pixel_h: height,
        ..Default::default()
    };
    Ok(fence)
}

fn add_fence(app: &AppHandle, fence: &FenceSettings) -> Result<(), String> {
    let state = app.state::<AppState>();
    {
        let mut shared = state.shared.lock().unwrap_or_else(|e| e.into_inner());
        let desktop = &mut shared.config.desktop;
        if desktop.fences.len() >= FENCE_MAX || desktop.fences.iter().any(|f| f.id == fence.id) {
            return Err("格子列表已变化，请重试".into());
        }
        desktop.enabled = true;
        desktop.fences.push(fence.clone());
    }
    save_fence_config(app)
}

#[tauri::command(async)]
pub(super) fn fence_create(path: String, app: AppHandle) -> Result<FenceSettings, String> {
    let path = path.trim().replace('/', "\\");
    if path.is_empty() {
        return Err("先选一个文件夹".to_string());
    }
    let folder = PathBuf::from(&path);
    if !folder.is_dir() {
        return Err("文件夹不存在".to_string());
    }
    let desktop = desktop_snapshot(&app);
    let title = folder
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("格子")
        .to_string();
    let id = fence_next_id(&desktop);
    let fence = fence_place(&desktop, id, title, path.clone(), FenceKind::Folder)?;
    add_fence(&app, &fence)?;
    log::info!("fence {}: created for {path}", fence.id);
    Ok(fence)
}

/// 新建一个收纳盒：幕后目录建在「文档\HexBench 收纳」下面，格子绑定它。
/// 目录名用标题 + id，标题之后改了也不会把目录搬来搬去。
#[tauri::command(async)]
pub(super) fn fence_create_box(title: String, app: AppHandle) -> Result<FenceSettings, String> {
    let desktop = desktop_snapshot(&app);
    if desktop.fences.len() >= FENCE_MAX {
        return Err(format!("最多放 {FENCE_MAX} 个格子"));
    }
    let title = {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            "收纳盒".to_string()
        } else {
            trimmed.chars().take(24).collect()
        }
    };
    let id = fence_next_id(&desktop);
    let store = fence_store_root()?.join(format!("{}-{}", sanitize_dir_name(&title), &id[1..]));
    std::fs::create_dir_all(&store).map_err(|error| format!("建收纳目录失败：{error}"))?;
    let fence = fence_place(
        &desktop,
        id,
        title,
        store.to_string_lossy().to_string(),
        FenceKind::Bucket,
    )?;
    add_fence(&app, &fence)?;
    log::info!("fence {}: created bucket at {}", fence.id, store.display());
    Ok(fence)
}

/// 设置页里「来源：桌面 / 下载」这两个快捷按钮用的真实路径
/// （OneDrive 重定向过的机器上跟 `%USERPROFILE%` 拼出来的不一样）。
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(super) struct KnownFoldersDto {
    pub(super) desktop: Option<String>,
    pub(super) downloads: Option<String>,
    pub(super) documents: Option<String>,
}

#[tauri::command]
pub(super) fn fence_known_folders() -> KnownFoldersDto {
    let path = |dir: Option<PathBuf>| dir.map(|dir| dir.to_string_lossy().to_string());
    KnownFoldersDto {
        desktop: path(hexbench_core::sys::desktop_dir()),
        downloads: path(hexbench_core::sys::downloads_dir()),
        documents: path(hexbench_core::sys::documents_dir()),
    }
}

/// 收纳盒里还有多少东西：删除前给设置页看，好决定文件怎么处理。
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(super) struct BoxInfoDto {
    pub(super) store: String,
    items: usize,
    folders: usize,
    bytes: u64,
    skipped: usize,
}

/// 只统计，不把子项交给删除/移出操作。遇到链接、联接点等重解析点时不跨越目录边界。
fn box_info(store: String) -> BoxInfoDto {
    use std::os::windows::fs::MetadataExt;
    const REPARSE_POINT: u32 = 0x400;
    let mut pending = vec![PathBuf::from(&store)];
    let mut info = BoxInfoDto {
        store,
        items: 0,
        folders: 0,
        bytes: 0,
        skipped: 0,
    };
    if std::fs::symlink_metadata(&pending[0]).is_ok_and(|meta| meta.file_attributes() & REPARSE_POINT != 0) {
        info.skipped = 1;
        return info;
    }
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            info.skipped += 1;
            continue;
        };
        for entry in entries {
            let Ok((entry, meta)) = entry.and_then(|entry| entry.metadata().map(|meta| (entry, meta))) else {
                info.skipped += 1;
                continue;
            };
            if meta.file_attributes() & REPARSE_POINT != 0 {
                info.skipped += 1;
            } else if meta.is_dir() {
                info.folders += 1;
                pending.push(entry.path());
            } else {
                info.items += 1;
                info.bytes = info.bytes.saturating_add(meta.len());
            }
        }
    }
    info
}

#[tauri::command(async)]
pub(super) fn fence_box_info(id: String, app: AppHandle) -> Option<BoxInfoDto> {
    let fence = desktop_snapshot(&app)
        .fences
        .into_iter()
        .find(|fence| fence.id == id)?;
    fence.is_bucket().then(|| box_info(fence.path))
}

/// 删除格子。收纳盒里的文件怎么处理由设置页传 `mode`：
/// `release` 搬到桌面、`purge` 删到回收站、其余（`keep` / 空）留在目录里。
/// 绑文件夹的格子本来就不动文件，`mode` 无所谓。
#[tauri::command(async)]
pub(super) fn fence_delete(id: String, mode: Option<String>, app: AppHandle) -> Result<(), String> {
    let desktop = desktop_snapshot(&app);
    let Some(fence) = desktop.fences.iter().find(|fence| fence.id == id).cloned() else {
        return Ok(());
    };
    if fence.is_bucket() {
        let store = PathBuf::from(&fence.path);
        use std::os::windows::fs::MetadataExt;
        if matches!(mode.as_deref(), Some("purge" | "release"))
            && std::fs::symlink_metadata(&store)
                .map_err(|e| e.to_string())?
                .file_attributes()
                & 0x400
                != 0
        {
            return Err("收纳目录指向其他位置，请选择保留文件并手动检查".into());
        }
        // 只处理顶层项目，每个子目录交给 Shell 整体移动一次。
        let entries = match mode.as_deref() {
            Some("purge" | "release") => std::fs::read_dir(&store)
                .and_then(|entries| {
                    entries
                        .map(|e| e.map(|entry| entry.path()))
                        .collect::<std::io::Result<Vec<_>>>()
                })
                .map_err(|e| format!("读取收纳盒失败，已保留收纳盒：{e}"))?,
            _ => Vec::new(),
        };
        if !entries.is_empty() {
            match mode.as_deref() {
                Some("release") => {
                    let dest = hexbench_core::sys::desktop_dir().ok_or("找不到桌面目录")?;
                    let moved = hexbench_core::shell_ops::move_into(&entries, &dest)
                        .map_err(|error| format!("把文件移到桌面失败：{error}"))?;
                    if moved != entries.len() {
                        return Err("部分文件未移出，已保留收纳盒".into());
                    }
                }
                Some("purge") => {
                    hexbench_core::shell_ops::trash(&entries)
                        .map_err(|error| format!("删除文件失败：{error}"))?;
                }
                _ => {}
            }
        }
        // 空了就顺手删掉；还有东西（keep）就留着。
        if let Err(error) = std::fs::remove_dir(&store) {
            if matches!(mode.as_deref(), Some("purge" | "release"))
                && error.kind() != std::io::ErrorKind::NotFound
            {
                return Err(format!("收纳目录未清空，已保留收纳盒：{error}"));
            }
        }
    }
    {
        let state = app.state::<AppState>();
        let mut shared = state.shared.lock().unwrap_or_else(|e| e.into_inner());
        shared.config.desktop.fences.retain(|fence| fence.id != id);
    }
    save_fence_config(&app)?;
    log::info!("fence {id}: deleted (mode={:?})", mode);
    Ok(())
}

#[tauri::command]
pub(super) fn fence_set_enabled(enabled: bool, app: AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    state
        .shared
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .config
        .desktop
        .enabled = enabled;
    save_fence_config(&app)
}

/// 设置页里的两个滑块 / 开关：写进配置后由管理器重推一帧，不等重启。
#[tauri::command]
pub(super) fn fence_set_appearance(opacity: u32, frosted: bool, app: AppHandle) -> Result<(), String> {
    {
        let state = app.state::<AppState>();
        let mut shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        shared.config.desktop.opacity = opacity;
        shared.config.desktop.frosted = frosted;
        shared.config.desktop.clamp_opacity();
    }
    save_fence_config(&app)
}

/// 桌面右键菜单跟着 `desktop.contextMenu` 走：开着就写注册表（每次启动对一遍，
/// 应用升级 / 换目录之后菜单指向的仍是当前 exe），关掉就删掉自己那一项。
///
/// 界面上没有这个开关，`contextMenu: false` 只是配置里的逃生口。
pub(super) fn apply_desktop_menu(enabled: bool) -> Result<(), String> {
    if !enabled {
        return hexbench_core::desktop_menu::uninstall();
    }
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    hexbench_core::desktop_menu::install(&exe)
}

/// 右键菜单「新建格子…」：选一个文件夹，选中就放一个格子上去。
fn fence_pick_and_create(app: &AppHandle) {
    use tauri_plugin_dialog::DialogExt;
    // 冷启动时这个线程比事件循环还早：稍等一下再弹对话框。
    thread::sleep(Duration::from_millis(500));
    let handle = app.clone();
    handle
        .dialog()
        .file()
        .set_title("选择要放进桌面格子的文件夹")
        .pick_folder(move |picked| {
            let Some(folder) =
                picked.and_then(|file| file.as_path().map(|path| path.to_string_lossy().to_string()))
            else {
                return;
            };
            if let Err(error) = fence_create(folder, handle.clone()) {
                log::warn!("fence: create from menu failed: {error}");
            }
        });
}

/// 桌面右键菜单转过来的命令行参数；接住了返回 true。
///
/// 菜单项只带一个参数（见 `hexbench_core::desktop_menu`），真正的动作在
/// 已经在跑的实例里做：单实例插件会把参数转交给它。
pub(super) fn menu_args_handled(app: &AppHandle, args: &[String]) -> bool {
    if args.iter().any(|arg| arg == "--fence-create-pick") {
        let handle = app.clone();
        thread::spawn(move || fence_pick_and_create(&handle));
        return true;
    }
    // 右键菜单「新建收纳盒」：没有文件夹要选，直接建一个幕后目录的盒子。
    if args.iter().any(|arg| arg == "--box-create") {
        let handle = app.clone();
        thread::spawn(move || {
            // 冷启动时事件循环还没跑起来，稍等一下再建窗口（同 fence_pick_and_create）。
            thread::sleep(Duration::from_millis(700));
            match fence_create_box(String::new(), handle) {
                Ok(fence) => log::info!("fence: menu created box {}", fence.id),
                Err(error) => log::warn!("fence: menu create box failed: {error}"),
            }
        });
        return true;
    }
    if args.iter().any(|arg| arg == "--fence-toggle") {
        let handle = app.clone();
        thread::spawn(move || {
            let enabled = !desktop_snapshot(&handle).enabled;
            match fence_set_enabled(enabled, handle) {
                Ok(()) => log::info!("fence: menu toggle -> enabled={enabled}"),
                Err(error) => log::warn!("fence: menu toggle failed: {error}"),
            }
        });
        return true;
    }
    if args.iter().any(|arg| arg == "--desktop-settings") {
        let handle = app.clone();
        thread::spawn(move || open_settings("desktop".to_string(), None, handle));
        return true;
    }
    false
}

#[tauri::command]
// 前端一次提交改动项，参数形状就是 invoke 的对象字段；拆成 struct 反而要改前端。
#[allow(clippy::too_many_arguments)]
pub(super) fn fence_update(
    id: String,
    title: Option<String>,
    path: Option<String>,
    rolled: Option<bool>,
    visible: Option<bool>,
    zoom: Option<u32>,
    sort_key: Option<String>,
    sort_dir: Option<i32>,
    locked: Option<bool>,
    view: Option<String>,
    rules: Option<Vec<FenceRule>>,
    rules_auto: Option<bool>,
    app: AppHandle,
) -> Result<(), String> {
    let path = path.map(|p| p.trim().replace('/', "\\"));
    if path
        .as_ref()
        .is_some_and(|p| !p.is_empty() && !Path::new(p).is_dir())
    {
        return Err("文件夹不存在".into());
    }
    {
        let state = app.state::<AppState>();
        let mut shared = state.shared.lock().unwrap_or_else(|e| e.into_inner());
        let desktop = &mut shared.config.desktop;
        let Some(fence) = desktop.fences.iter_mut().find(|fence| fence.id == id) else {
            return Err("格子不在了".to_string());
        };
        if let Some(title) = title {
            fence.title = title.trim().to_string();
        }
        if let Some(path) = path {
            // 收纳盒的「文件夹」是应用自己建的幕后目录，不能换成别的。
            if fence.is_bucket() {
                return Err("收纳盒不能更换文件夹".to_string());
            }
            fence.path = path;
        }
        if let Some(mut rules) = rules {
            // 设置页新加的规则没有 id：这里补一个，之后增删按 id 配对。
            for rule in &mut rules {
                if rule.id.trim().is_empty() {
                    rule.id = format!(
                        "r{:x}{:x}",
                        now_millis(),
                        FENCE_SEQ.fetch_add(1, Ordering::Relaxed)
                    );
                }
            }
            fence.rules = rules;
            fence.clamp_rules();
        }
        if let Some(rules_auto) = rules_auto {
            fence.rules_auto = rules_auto;
        }
        if let Some(rolled) = rolled {
            fence.rolled = rolled;
        }
        if let Some(visible) = visible {
            fence.visible = visible;
        }
        if let Some(zoom) = zoom {
            fence.zoom = zoom;
        }
        if let Some(sort_key) = sort_key {
            fence.sort_key = sort_key;
        }
        if let Some(sort_dir) = sort_dir {
            fence.sort_dir = sort_dir;
        }
        if let Some(locked) = locked {
            fence.locked = locked;
        }
        if let Some(view) = view {
            fence.view = if view == hexbench_core::config::FENCE_VIEW_LIST {
                hexbench_core::config::FENCE_VIEW_LIST.to_string()
            } else {
                hexbench_core::config::FENCE_VIEW_GRID.to_string()
            };
        }
        fence.clamp_zoom();
    }
    save_fence_config(&app)?;
    Ok(())
}

/// 拖动循环：网页格子走命令、原生格子走 `Event::BeginMove`，共用这一份。
pub(super) fn fence_run_move(app: AppHandle, id: String, hwnd: isize, scale: f64) {
    let Some(start) = hexbench_core::sys::window_rect(hwnd) else {
        return;
    };
    let origin = hexbench_core::sys::cursor_position();
    let snap = fence_snap_setup(&app, &id, start, scale);
    let handle = app.clone();
    let moved_id = id.clone();
    thread::spawn(move || {
        let mut last: Option<Rect> = None;
        loop {
            if !hexbench_core::sys::left_button_down() {
                break;
            }
            let (cursor_x, cursor_y) = hexbench_core::sys::cursor_position();
            let dx = cursor_x - origin.0;
            let dy = cursor_y - origin.1;
            let raw = Rect::new(
                start.left + dx,
                start.top + dy,
                start.right + dx,
                start.bottom + dy,
            );
            // 按住 Alt 临时关掉吸附（也关网格），和成熟实现的习惯一致。
            let cfg = if hexbench_core::sys::alt_down() {
                hexbench_core::snap::SnapConfig {
                    enabled: false,
                    grid: 0,
                    ..snap.cfg
                }
            } else {
                snap.cfg
            };
            let snapped = hexbench_core::snap::snap_move(raw, snap.work, &snap.others, cfg);
            // 拖到屏幕边上就顶住：拖动过程中不夹的话，窗口可以跟着光标跑出工作区，
            // 松手时再夹回来，用户看到的就是卡片「跳」一下。
            let (left, top) = hexbench_core::sys::clamp_to_work_area(
                snapped.rect.left,
                snapped.rect.top,
                snapped.rect.width(),
                snapped.rect.height(),
            );
            let rect = Rect::new(
                left,
                top,
                left + snapped.rect.width(),
                top + snapped.rect.height(),
            );
            if last != Some(rect) {
                hexbench_core::sys::set_window_rect(hwnd, rect);
                last = Some(rect);
            }
            // 每帧都交过去：画布是懒建的，页面挂载前的事件会丢，由 guides_update
            // 里的心跳去补；线消失时也要靠它把旧线擦掉。
            guides_update(&handle, snapped.guides);
            thread::sleep(Duration::from_millis(8));
        }
        guides_clear();
        // 松手后夹进显示器工作区：标题条不能被拖到屏幕外面找不回来。
        if let Some(rect) = hexbench_core::sys::window_rect(hwnd) {
            let (left, top) =
                hexbench_core::sys::clamp_to_work_area(rect.left, rect.top, rect.width(), rect.height());
            let clamped = Rect::new(left, top, left + rect.width(), top + rect.height());
            if clamped != rect {
                hexbench_core::sys::set_window_rect(hwnd, clamped);
            }
        }
        hexbench_core::sys::anchor_above_desktop(hwnd);
        fence_persist_geometry(&handle, &moved_id, hwnd);
    });
}

/// 缩放循环：同上，两种窗口共用。
pub(super) fn fence_run_resize(
    app: AppHandle,
    id: String,
    hwnd: isize,
    edge: &str,
    scale: f64,
) -> Result<(), String> {
    let edge = hexbench_core::snap::Edge::parse(edge).ok_or("未知的缩放边")?;
    let start = hexbench_core::sys::window_rect(hwnd).ok_or("拿不到窗口位置")?;
    let origin = hexbench_core::sys::cursor_position();
    let rolled = desktop_snapshot(&app)
        .fences
        .iter()
        .find(|fence| fence.id == id)
        .map(|fence| fence.rolled)
        .unwrap_or(false);
    let snap = fence_snap_setup(&app, &id, start, scale);
    let min_width = (FENCE_MIN_W_LOGICAL * scale).round() as i32;
    let min_height = (FENCE_MIN_H_LOGICAL * scale).round() as i32;
    let handle = app.clone();
    let resized_id = id.clone();
    thread::spawn(move || {
        let mut last: Option<Rect> = None;
        loop {
            if !hexbench_core::sys::left_button_down() {
                break;
            }
            let (cursor_x, cursor_y) = hexbench_core::sys::cursor_position();
            let dx = cursor_x - origin.0;
            let dy = cursor_y - origin.1;
            let mut left = start.left;
            let mut top = start.top;
            let mut right = start.right;
            let mut bottom = start.bottom;
            if edge.moves_west() {
                left = (start.left + dx).min(start.right - min_width);
            }
            if edge.moves_east() {
                right = (start.right + dx).max(start.left + min_width);
            }
            // 卷起状态固定高度，只允许改宽（PecoFence 的同一规则）。
            if !rolled {
                if edge.moves_north() {
                    top = (start.top + dy).min(start.bottom - min_height);
                }
                if edge.moves_south() {
                    bottom = (start.bottom + dy).max(start.top + min_height);
                }
            }
            let raw = Rect::new(left, top, right, bottom);
            let cfg = if hexbench_core::sys::alt_down() {
                hexbench_core::snap::SnapConfig {
                    enabled: false,
                    grid: 0,
                    ..snap.cfg
                }
            } else {
                snap.cfg
            };
            let snapped = hexbench_core::snap::snap_resize(
                raw,
                edge,
                snap.work,
                &snap.others,
                cfg,
                min_width,
                if rolled { raw.height() } else { min_height },
            );
            let mut rect = snapped.rect;
            if rolled {
                rect.top = start.top;
                rect.bottom = start.bottom;
            }
            if last != Some(rect) {
                hexbench_core::sys::set_window_rect(hwnd, rect);
                last = Some(rect);
            }
            // 每帧都交过去，靠 guides_update 的心跳补上早丢的事件。
            guides_update(&handle, snapped.guides);
            thread::sleep(Duration::from_millis(8));
        }
        guides_clear();
        hexbench_core::sys::anchor_above_desktop(hwnd);
        fence_persist_geometry(&handle, &resized_id, hwnd);
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_counts_nested_files_and_empty_folders() {
        let root = std::env::temp_dir().join(format!("hexbench-box-{}-{}", std::process::id(), now_millis()));
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir_all(root.join("文档/空目录")).unwrap();
        std::fs::create_dir(root.join("图片")).unwrap();
        std::fs::write(root.join("文档/a.txt"), b"abc").unwrap();
        std::fs::write(root.join("图片/b.png"), b"test").unwrap();
        std::fs::write(root.join("图片/c.png"), b"ok").unwrap();
        let info = box_info(root.to_string_lossy().into_owned());
        assert_eq!((info.items, info.folders, info.bytes, info.skipped), (3, 3, 9, 0));
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(box_info(root.to_string_lossy().into_owned()).skipped, 1);
    }
}
