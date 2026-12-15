use super::file_actions::{UndoOp, push_undo};
use super::launcher_window::{LAUNCHER_DROP_TARGET, panel_visible};
use super::settings_window::{MAIN_SHOW_GEN, lock_main_lifecycle, open_main_now, show_main_window};
use super::*;

/// 呼出面板里的一行（文件或文件夹）。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LauncherItem {
    pub(super) name: String,
    pub(super) path: String,
    pub(super) is_dir: bool,
    pub(super) size: u64,
    pub(super) modified: i64,
    pub(super) icon: Option<String>,
}

pub(super) fn list_folder(path: &std::path::Path, with_icons: bool) -> Vec<LauncherItem> {
    /// 一次性接口的上限。面板本身走流式接口、不设上限；这个只用于预读和
    /// 其他调用方，留个很大的值防止一次吐出几十万条把 IPC 撑爆。
    const LIST_LIMIT: usize = 20_000;

    let mut items = Vec::new();
    for_each_item(path, with_icons, |item| {
        items.push(item);
        items.len() < LIST_LIMIT
    });
    if items.len() >= LIST_LIMIT {
        log::warn!(
            "launcher: {} 里的条目超过 {LIST_LIMIT}，一次性接口只给前 {LIST_LIMIT} 项",
            path.display()
        );
    }
    sort_items(&mut items);
    items
}

fn sort_items(items: &mut [LauncherItem]) {
    // 文件夹永远在前，其余按名字（和资源管理器的默认排序一致）。
    items.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

/// 逐条遍历一个目录。`emit` 返回 false 表示不再继续。
pub(super) fn for_each_item(
    path: &std::path::Path,
    with_icons: bool,
    mut emit: impl FnMut(LauncherItem) -> bool,
) -> usize {
    use std::os::windows::fs::MetadataExt;

    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;

    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    let mut count = 0usize;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let item_path = entry.path();
        let metadata = entry.metadata().ok();
        // 和资源管理器的默认视图一致：隐藏文件和系统文件不列出来。
        if metadata
            .as_ref()
            .is_some_and(|meta| meta.file_attributes() & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0)
        {
            continue;
        }
        let is_dir = metadata.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let size = metadata.as_ref().map(|m| m.len()).unwrap_or(0);
        let modified = metadata
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let icon = if with_icons {
            hexbench_core::icons::file_icon_base64(&item_path, is_dir)
        } else {
            None
        };
        count += 1;
        if !emit(LauncherItem {
            name,
            path: item_path.to_string_lossy().to_string(),
            is_dir,
            size,
            modified,
            icon,
        }) {
            break;
        }
    }
    count
}

/// 流式列目录的一页。面板先拿到第一批就能画，剩下的边读边补。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LauncherPage {
    pub(super) items: Vec<LauncherItem>,
    pub(super) done: bool,
}

/// 启动器：根目录下的每个子文件夹就是一个分类。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LauncherCategory {
    pub(super) name: String,
    pub(super) path: String,
    pub(super) count: usize,
    /// 面板里是否隐藏这一项。
    pub(super) hidden: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LauncherRoot {
    pub(super) root: String,
    pub(super) categories: Vec<LauncherCategory>,
    /// 「全部」那一项在面板里是否显示。
    pub(super) all_visible: bool,
    /// 常用文件夹（按用户排好的顺序），面板左侧直接列出来。
    pub(super) folders: Vec<String>,
    /// 面板里的网址分组。
    pub(super) sites: Vec<hexbench_core::config::LauncherSite>,
    /// 设置里的「内置网页」开关：开着就默认展开右侧网页栏。
    pub(super) web_enabled: bool,
    /// 设置里的「收藏」开关：关掉就不显示收藏那一栏。
    pub(super) notes_enabled: bool,
    pub(super) notes_send_enter: bool,
    /// 已经钉在桌面上的笔记 id（面板据此把图钉按钮显示成「已钉」）。
    pub(super) notes_pinned: Vec<String>,
    /// 上次用的视图和排序（快速启动 / 分类这一组）。
    pub(super) view: String,
    pub(super) sort_key: String,
    pub(super) sort_dir: i32,
    /// 快速访问（钉住的文件夹）单独记的一套；没单独设过就等于上面那套。
    pub(super) pinned_view: String,
    pub(super) pinned_sort_key: String,
    pub(super) pinned_sort_dir: i32,
    /// 文件区排版缩放的百分比；快速访问那套没单独设过时就是分类那套。
    pub(super) view_zoom: u32,
    pub(super) pinned_view_zoom: u32,
    /// 快速访问是否已经单独设过（没设过就跟着分类那套走）。
    pub(super) pinned_view_set: bool,
    /// 下次呼出要不要回到上次的位置。
    pub(super) remember_location: bool,
    pub(super) last_kind: String,
    pub(super) last_base: String,
    pub(super) last_label: String,
    pub(super) last_path: String,
    /// 上次停在「快速访问」那一行（而不是启动分类）。
    pub(super) last_pinned: bool,
    /// 文件区右键滑动的手势设置。
    pub(super) gestures: hexbench_core::config::GestureSettings,
}
/// 扫一个目录，把子文件夹当成分类；排序按配置里的顺序，其余按名字。
fn scan_categories(root: &str, order: &[String], hidden: &[String]) -> Vec<LauncherCategory> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut list: Vec<LauncherCategory> = Vec::new();
    for entry in entries.flatten() {
        if !entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let count = std::fs::read_dir(&path)
            .map(|reader| reader.flatten().count())
            .unwrap_or(0);
        let is_hidden = hidden.iter().any(|entry| entry == &name);
        list.push(LauncherCategory {
            name,
            path: path.to_string_lossy().to_string(),
            count,
            hidden: is_hidden,
        });
    }
    let rank = |name: &str| -> usize { order.iter().position(|entry| entry == name).unwrap_or(usize::MAX) };
    list.sort_by(|a, b| {
        rank(&a.name)
            .cmp(&rank(&b.name))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    list
}

/// 设置页用：直接扫这个路径，不读「当前根目录」。
///
/// 之前是让设置页复用 `launcher_categories`，可它读的是已保存的配置：
/// 刚在对话框里选完文件夹时配置还没落盘，扫到的是旧的空路径，于是显示
/// 「这个目录下还没有子文件夹」。传路径进来就没有这个竞态了。
#[tauri::command]
pub(super) async fn launcher_categories_at(path: String, app: AppHandle) -> Vec<LauncherCategory> {
    let (order, hidden) = {
        let state = app.state::<AppState>();
        let shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (
            shared.config.launcher.category_order.clone(),
            shared.config.launcher.hidden_categories.clone(),
        )
    };
    tauri::async_runtime::spawn_blocking(move || {
        if path.trim().is_empty() {
            return Vec::new();
        }
        scan_categories(&path, &order, &hidden)
    })
    .await
    .unwrap_or_default()
}
#[tauri::command]
pub(super) async fn launcher_categories(app: AppHandle) -> LauncherRoot {
    // 同样要离开主线程：这里会逐个子文件夹 read_dir 数条目。
    tauri::async_runtime::spawn_blocking(move || launcher_root(&app))
        .await
        .unwrap_or_else(|_| LauncherRoot {
            root: String::new(),
            categories: Vec::new(),
            all_visible: false,
            folders: Vec::new(),
            sites: Vec::new(),
            web_enabled: false,
            notes_enabled: false,
            notes_send_enter: false,
            notes_pinned: Vec::new(),
            view: "grid".to_string(),
            sort_key: "name".to_string(),
            sort_dir: 1,
            pinned_view: "grid".to_string(),
            pinned_sort_key: "name".to_string(),
            pinned_sort_dir: 1,
            view_zoom: 100,
            pinned_view_zoom: 100,
            pinned_view_set: false,
            remember_location: false,
            last_kind: String::new(),
            last_base: String::new(),
            last_label: String::new(),
            last_path: String::new(),
            last_pinned: false,
            gestures: hexbench_core::config::GestureSettings::default(),
        })
}

/// 100 是默认也是最小，最多放到 150；越界（旧配置没有这个字段时是 0、
/// 以前存过更小的值）当作 100，界面拿到的永远是能直接用的值。
pub(super) fn clamp_zoom(value: u32) -> u32 {
    if (100..=150).contains(&value) { value } else { 100 }
}

fn launcher_root(app: &AppHandle) -> LauncherRoot {
    let state = app.state::<AppState>();
    let shared = state
        .shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = shared.config.launcher.root.clone();
    let location = shared.config.launcher.last_location.clone();
    let remember_location = shared.config.launcher.remember_location;
    let folders = shared.config.launcher.folders.clone();
    let sites = shared.config.launcher.sites.clone();
    let category_order = shared.config.launcher.category_order.clone();
    let hidden = shared.config.launcher.hidden_categories.clone();
    let view = shared.config.launcher.view.clone();
    let sort_key = shared.config.launcher.sort_key.clone();
    let sort_dir = shared.config.launcher.sort_dir;
    // 快速访问那一组还没单独设过时，先用分类这套，界面拿到的永远是能直接用的值。
    let pinned_view = match shared.config.launcher.pinned_view.as_str() {
        "" => view.clone(),
        other => other.to_string(),
    };
    let pinned_sort_key = match shared.config.launcher.pinned_sort_key.as_str() {
        "" => sort_key.clone(),
        other => other.to_string(),
    };
    let pinned_sort_dir = match shared.config.launcher.pinned_sort_dir {
        0 => sort_dir,
        other => other,
    };
    let view_zoom = clamp_zoom(shared.config.launcher.view_zoom);
    let pinned_view_zoom = match shared.config.launcher.pinned_view_zoom {
        0 => view_zoom,
        other => clamp_zoom(other),
    };
    let pinned_view_set = !shared.config.launcher.pinned_view.is_empty();
    let web_enabled = shared.config.launcher.web_enabled;
    let notes_enabled = shared.config.notes.enabled;
    let notes_send_enter = shared.config.notes.send_enter;
    let notes_pinned: Vec<String> = shared
        .config
        .notes
        .pinned
        .iter()
        .map(|pin| pin.id.clone())
        .collect();
    let gestures = shared.config.launcher.gestures.clone();
    drop(shared);
    let all_visible = !hidden.iter().any(|entry| entry == "__all__");
    let empty = |root: String| LauncherRoot {
        root,
        categories: Vec::new(),
        all_visible,
        folders: folders.clone(),
        sites: sites.clone(),
        web_enabled,
        notes_enabled,
        notes_send_enter,
        notes_pinned: notes_pinned.clone(),
        view: view.clone(),
        sort_key: sort_key.clone(),
        sort_dir,
        pinned_view: pinned_view.clone(),
        pinned_sort_key: pinned_sort_key.clone(),
        pinned_sort_dir,
        view_zoom,
        pinned_view_zoom,
        pinned_view_set,
        remember_location,
        last_kind: location.kind.clone(),
        last_base: location.base.clone(),
        last_label: location.label.clone(),
        last_path: location.path.clone(),
        last_pinned: location.pinned,
        gestures: gestures.clone(),
    };
    if root.trim().is_empty() {
        return empty(root);
    }
    if !std::path::Path::new(&root).is_dir() {
        return empty(root);
    }
    let list = scan_categories(&root, &category_order, &hidden);
    LauncherRoot {
        root,
        categories: list,
        all_visible,
        folders,
        sites,
        web_enabled,
        notes_enabled,
        notes_send_enter,
        notes_pinned,
        view,
        sort_key,
        sort_dir,
        pinned_view,
        pinned_sort_key,
        pinned_sort_dir,
        view_zoom,
        pinned_view_zoom,
        pinned_view_set,
        remember_location,
        last_kind: location.kind,
        last_base: location.base,
        last_label: location.label,
        last_path: location.path,
        last_pinned: location.pinned,
        gestures,
    }
}

/// 记住面板这次停在哪儿（只有开启「记住上次位置」时才写盘）。
#[tauri::command]
pub(super) fn launcher_save_location(
    kind: String,
    base: String,
    label: String,
    path: String,
    pinned: Option<bool>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let pinned = pinned.unwrap_or(false);
    let mut shared = state
        .shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let launcher = &mut shared.config.launcher;
    if !launcher.remember_location {
        return Ok(());
    }
    if launcher.last_location.kind == kind
        && launcher.last_location.base == base
        && launcher.last_location.path == path
        && launcher.last_location.pinned == pinned
    {
        return Ok(());
    }
    launcher.last_location = hexbench_core::config::LauncherLocation {
        kind,
        base,
        label,
        path,
        pinned,
    };
    drop(shared);
    state.persist_current().map_err(|error| error.to_string())
}

/// 从面板跳到设置页：把主窗口叫出来，再告诉前端要打开哪一页。
#[tauri::command]
pub(super) fn open_settings(page: String, tab: Option<String>, app: AppHandle) {
    {
        let _lifecycle = lock_main_lifecycle();
        if let Some(window) = app.get_webview_window("main") {
            MAIN_SHOW_GEN.fetch_add(1, Ordering::SeqCst);
            show_main_window("settings", &window);
            let _ = app.emit("navigate", serde_json::json!({ "page": page, "tab": tab }));
            return;
        }
        // 主窗口被销毁了（关掉一阵子会自动销毁），或者开机自启时根本没建过：
        // 这时 emit 没有页面接。记下目标页，等窗口建好、页面挂载时自己来取
        // （见 `take_pending_page`）。建窗口要走工作线程，不能在命令里直接建。
        if let Ok(mut pending) = app.state::<AppState>().pending_page.lock() {
            *pending = Some((page, tab));
        }
    }
    let handle = app.clone();
    thread::spawn(move || open_main_now(&handle));
}

/// 主窗口页面挂载时来取「本来要去的那一页」；没有就返回 null。
#[tauri::command]
pub(super) fn take_pending_page(
    app: AppHandle,
    window: tauri::WebviewWindow,
) -> Option<(String, Option<String>)> {
    settings_window::frontend_mounted(&window);
    app.state::<AppState>()
        .pending_page
        .lock()
        .ok()
        .and_then(|mut pending| pending.take())
}
/// 记住面板的视图和排序方式。`pinned` 表示这份是「快速访问」那一组的，
/// 和「快速启动」（分类）各记各的。
#[tauri::command]
pub(super) fn launcher_save_view(
    view: String,
    sort_key: String,
    sort_dir: i32,
    zoom: u32,
    pinned: bool,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let mut shared = state
        .shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let launcher = &mut shared.config.launcher;
    let (slot_view, slot_key, slot_dir, slot_zoom) = if pinned {
        (
            &mut launcher.pinned_view,
            &mut launcher.pinned_sort_key,
            &mut launcher.pinned_sort_dir,
            &mut launcher.pinned_view_zoom,
        )
    } else {
        (
            &mut launcher.view,
            &mut launcher.sort_key,
            &mut launcher.sort_dir,
            &mut launcher.view_zoom,
        )
    };
    let zoom = clamp_zoom(zoom);
    if *slot_view == view && *slot_key == sort_key && *slot_dir == sort_dir && *slot_zoom == zoom {
        return Ok(());
    }
    *slot_view = view;
    *slot_key = sort_key;
    *slot_dir = sort_dir;
    *slot_zoom = zoom;
    drop(shared);
    state.persist_current().map_err(|error| error.to_string())
}
/// 把文件移进某个文件夹（面板内部拖拽用）。
#[tauri::command(async)]
pub(super) fn launcher_move_into(dest: String, paths: Vec<String>, app: AppHandle) -> Result<usize, String> {
    let dir = PathBuf::from(&dest);
    if !dir.is_dir() {
        return Err("目标文件夹不存在".to_string());
    }
    let sources: Vec<PathBuf> = paths
        .iter()
        .map(PathBuf::from)
        .filter(|path| path.exists())
        .collect();
    if sources.is_empty() {
        log::warn!("launcher: nothing to move, sources are gone: {paths:?}");
        return Err("文件已经不在了".to_string());
    }
    // 整批只交给 Shell 一次。取消和部分失败都不能重试，已完成的项仍应可撤销。
    let sources: Vec<_> = sources
        .into_iter()
        .filter(|source| source.parent() != Some(dir.as_path()) && source != &dir)
        .collect();
    let expected: Vec<(PathBuf, PathBuf)> = sources
        .iter()
        .filter_map(|source| {
            let name = source.file_name()?;
            let target = dir.join(name);
            (!target.exists()).then(|| (target, source.clone()))
        })
        .collect();
    let result = hexbench_core::shell_ops::move_into(&sources, &dir);
    // 记下「新位置 ← 旧位置」，撤销时搬回去。只记真正移动成功、
    // 而且目标名没有被系统改过的。
    let pairs: Vec<(PathBuf, PathBuf)> = expected
        .into_iter()
        .filter(|(target, source)| target.exists() && !source.exists())
        .collect();
    if !pairs.is_empty() {
        push_undo(UndoOp::Move(pairs));
    }
    let _ = app.emit("launcher-changed", ());
    result
}
/// 把文件复制进某个文件夹（按住 Ctrl 拖进来时用）。
#[tauri::command(async)]
pub(super) fn launcher_copy_into(dest: String, paths: Vec<String>, app: AppHandle) -> Result<usize, String> {
    let dir = PathBuf::from(&dest);
    if !dir.is_dir() {
        return Err("目标文件夹不存在".to_string());
    }
    let sources: Vec<PathBuf> = paths
        .iter()
        .map(PathBuf::from)
        .filter(|path| path.exists())
        .collect();
    if sources.is_empty() {
        log::warn!("launcher: nothing to copy, sources are gone: {paths:?}");
        return Err("文件已经不在了".to_string());
    }
    let copied = hexbench_core::shell_ops::copy_into(&sources, &dir)?;
    log::info!("launcher: copied {copied} item(s) into {}", dir.display());
    let _ = app.emit("launcher-changed", ());
    Ok(copied)
}
/// 删进回收站 / 撤销之后把键盘焦点抢回面板：系统处理回收站时会短暂抢走前台，
/// 焦点没回来的话紧接着按 Ctrl+Z 就没反应。
#[tauri::command]
pub(super) fn launcher_refocus(app: AppHandle) {
    let Some(window) = app.get_webview_window("launcher") else {
        return;
    };
    if !panel_visible(&window).unwrap_or(false) {
        return;
    }
    // 回收站那一下是异步收尾的：立刻抢前台会被它随后再抢走，等一小会儿。
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(180));
        let handle = window.clone();
        let _ = window.run_on_main_thread(move || {
            if let Ok(hwnd) = handle.hwnd() {
                let raw = hwnd.0 as isize;
                hexbench_core::sys::force_foreground(raw);
                // 光抢前台不够：系统操作会把键盘焦点留在顶层窗口上，页面
                // 一个按键都收不到。还要把焦点交回 WebView2 子窗口。
                hexbench_core::sys::focus_webview(raw);
            }
        });
    });
}
/// 面板告诉后端「我现在在哪个目录」，拖进来的文件就放进这里。
#[tauri::command]
pub(super) fn launcher_set_drop_target(path: Option<String>) {
    log::info!("launcher: drop target = {path:?}");
    if let Ok(mut target) = LAUNCHER_DROP_TARGET.lock() {
        *target = path.map(PathBuf::from);
    }
}
