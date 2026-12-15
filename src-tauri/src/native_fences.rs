use super::desktop::{
    desktop_snapshot, fence_delete, fence_expanded_rect, fence_run_move, fence_run_resize, save_fence_config,
};
use super::directory::{LauncherItem, for_each_item, launcher_copy_into, launcher_move_into};
use super::file_actions::launcher_rename;
use super::rules::run_rule_box;
use super::snap_guides::fence_persist_rect;
use super::watcher::FENCE_WATCH;
use super::*;

// ---------- 格子 ----------
//
// 渲染层在 `hexbench-fence`：一条自己的消息循环线程 + 一份 D3D11/D2D/DComp
// 设备。这里只负责把数据整理成 `Frame`：目录枚举复用 `for_each_item`，
// 排序按设置，图标走 `hexbench_core::icons` 的同一份磁盘缓存。

/// 当前活着的原生宿主。只有管理器线程会建 / 拆；watcher 线程只读克隆。
pub(super) static NATIVE_FENCES: Mutex<Option<Arc<hexbench_fence::NativeFences>>> = Mutex::new(None);
/// 每次推送内容都递增，用来丢弃晚到的图标批次。
static NATIVE_GEN: AtomicU64 = AtomicU64::new(1);
/// 原生格子的浏览历史：走过的目录（含绑定目录）+ 当前停在第几层。
/// 放这里而不是渲染层，拖动、排序、watcher 重推内容都不会把导航冲掉；
/// 右键手势的「后退 / 前进」按这份记录走，换绑目录时整段作废。
pub(super) struct NativeNav {
    pub(super) id: String,
    pub(super) entries: Vec<String>,
    pub(super) index: usize,
}
static NATIVE_NAV: Mutex<Vec<NativeNav>> = Mutex::new(Vec::new());

/// 「跟系统」时读注册表；AppsUseLightTheme = 0 表示深色。
fn system_uses_dark_theme() -> bool {
    use winreg::enums::HKEY_CURRENT_USER;
    winreg::RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize")
        .and_then(|key| key.get_value::<u32, _>("AppsUseLightTheme"))
        .map(|value| value == 0)
        .unwrap_or(false)
}

pub(super) fn ui_uses_dark_theme(app: &AppHandle) -> bool {
    match app
        .state::<AppState>()
        .shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .config
        .ui
        .theme
    {
        hexbench_core::config::Theme::Dark => true,
        hexbench_core::config::Theme::Light => false,
        hexbench_core::config::Theme::System => system_uses_dark_theme(),
    }
}

pub(super) fn native_host(app: &AppHandle) -> Option<Arc<hexbench_fence::NativeFences>> {
    static STARTING: Mutex<()> = Mutex::new(());
    let _start = STARTING.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(slot) = NATIVE_FENCES.lock() {
        if let Some(host) = slot.as_ref() {
            return Some(Arc::clone(host));
        }
    }
    let handle = app.clone();
    let sink: hexbench_fence::EventSink = Arc::new(move |event| match event {
        hexbench_fence::Event::Moved { id, rect } => {
            fence_persist_rect(
                &handle,
                &id,
                Rect::new(rect[0], rect[1], rect[0] + rect[2], rect[1] + rect[3]),
            );
        }
        hexbench_fence::Event::Rolled { id, rolled } => {
            native_edit_fence(&handle, &id, |fence| fence.rolled = rolled);
        }
        hexbench_fence::Event::Sort { id, key } => {
            native_edit_fence(&handle, &id, |fence| {
                // 和网页版一致：点同一列反转方向，换一列从升序开始。
                if fence.sort_key == key {
                    fence.sort_dir = -fence.sort_dir;
                } else {
                    fence.sort_key = key;
                    fence.sort_dir = 1;
                }
            });
        }
        hexbench_fence::Event::Lock { id, locked } => {
            native_edit_fence(&handle, &id, |fence| fence.locked = locked);
        }
        hexbench_fence::Event::View { id, view } => {
            let view = if view == hexbench_core::config::FENCE_VIEW_LIST {
                hexbench_core::config::FENCE_VIEW_LIST
            } else {
                hexbench_core::config::FENCE_VIEW_GRID
            };
            native_edit_fence(&handle, &id, |fence| fence.view = view.to_string());
        }
        hexbench_fence::Event::Rename { id, title } => {
            let title = title.trim().to_string();
            if !title.is_empty() {
                native_edit_fence(&handle, &id, |fence| fence.title = title);
            }
        }
        hexbench_fence::Event::RenameItem { id, path, name } => {
            // 改名要走 Shell（IFileOperation）：重活别占着格子的渲染线程，
            // 否则一次改名会把这一格连同拖拽一起卡住。
            let handle = handle.clone();
            thread::spawn(move || {
                // 和网页版的内联改名同一个入口：改名失败在格子里提示，不弹系统报错框。
                match launcher_rename(path, name, handle.clone()) {
                    Ok(_) => native_refresh(&handle, &id),
                    Err(error) => native_toast(&handle, &id, error),
                }
            });
        }
        hexbench_fence::Event::Hide { id } => {
            native_edit_fence(&handle, &id, |fence| fence.visible = false);
        }
        hexbench_fence::Event::Delete { id } => {
            if let Ok(mut nav) = NATIVE_NAV.lock() {
                nav.retain(|state| state.id != id);
            }
            let handle = handle.clone();
            thread::spawn(move || {
                // 和网页版「删除格子」同一个入口；收纳盒里的文件按 keep 处理，不删。
                if let Err(error) = fence_delete(id.clone(), None, handle.clone()) {
                    log::warn!("fence {id}: 原生菜单删除失败: {error}");
                }
            });
        }
        hexbench_fence::Event::Refresh { id } => {
            // 右键菜单（在渲染线程上弹，返回时已经关掉）之后重读目录：
            // 读目录、起图标批次都放到后台线程。
            let handle = handle.clone();
            thread::spawn(move || native_refresh(&handle, &id));
        }
        hexbench_fence::Event::Navigate { id, path } => {
            // 双击子文件夹：停在格子里看，不弹资源管理器。
            native_navigate(&handle, &id, path);
        }
        hexbench_fence::Event::Back { id } => {
            // 右键手势往回划：退到历史里的上一层。
            native_history_step(&handle, &id, true);
        }
        hexbench_fence::Event::Forward { id } => {
            // 右键手势往前划：回到刚退出去的那一层。
            native_history_step(&handle, &id, false);
        }
        hexbench_fence::Event::BeginMove { id, hwnd, scale } => {
            // 原生格子自己发起：标题条拖动交给和网页共用的吸附 / 参考线循环。
            fence_run_move(handle.clone(), id, hwnd, scale as f64);
        }
        hexbench_fence::Event::BeginResize {
            id,
            hwnd,
            edge,
            scale,
        } => {
            if let Err(error) = fence_run_resize(handle.clone(), id.clone(), hwnd, &edge, scale as f64) {
                log::warn!("native fence: 缩放失败: {error}");
                native_toast(&handle, &id, error);
            }
        }
        hexbench_fence::Event::ChangeFolder { id } => {
            native_change_folder(&handle, &id);
        }
        hexbench_fence::Event::RunRules { id } => {
            let handle = handle.clone();
            thread::spawn(move || {
                let dto = run_rule_box(&handle, &id, false);
                log::info!(
                    "native fence {id}: 立即整理 matched={} moved={}",
                    dto.matched,
                    dto.moved
                );
                let text = if dto.moved > 0 {
                    format!("已移动 {} 项，共匹配 {} 项", dto.moved, dto.matched)
                } else if dto.matched > 0 {
                    format!("匹配 {} 项，未移动任何项目", dto.matched)
                } else {
                    "没有可整理的项目".to_string()
                };
                native_toast(&handle, &id, text);
                native_refresh(&handle, &id);
            });
        }
        hexbench_fence::Event::Drop {
            id,
            dest,
            paths,
            copy,
        } => {
            // 和网页格子拖进去是同一条路：撞名自动编号、记撤销、广播刷新。
            if dest.trim().is_empty() || paths.is_empty() {
                return;
            }
            // 这里还在 OLE 的 Drop 回调里（渲染线程）：路径规范化、Shell 操作和
            // 整格重读都可能要几百毫秒（网络盘上规范化就可能卡住），同步做会把
            // 所有格子卡住、也拖着资源管理器的拖拽不放。全部放到工作线程。
            let worker = handle.clone();
            let fence_id = id.clone();
            thread::spawn(move || {
                // 格子里把文件拖到它自己所在的目录：系统仍会送一个 Drop，
                // 真搬的话就是「自己移进自己」，直接忽略。
                let dest_dir = Path::new(&dest)
                    .canonicalize()
                    .unwrap_or_else(|_| PathBuf::from(&dest));
                if !copy
                    && paths.iter().all(|path| {
                        Path::new(path)
                            .parent()
                            .map(|parent| {
                                parent.canonicalize().unwrap_or_else(|_| parent.to_path_buf()) == dest_dir
                            })
                            .unwrap_or(false)
                    })
                {
                    return;
                }
                let result = if copy {
                    launcher_copy_into(dest, paths, worker.clone())
                } else {
                    launcher_move_into(dest, paths, worker.clone())
                };
                match result {
                    Ok(count) => {
                        log::info!("native fence {fence_id}: 拖入 {count} 项 copy={copy}");
                        native_toast(
                            &worker,
                            &fence_id,
                            match (count, copy) {
                                (0, true) => "没有复制".to_string(),
                                (0, false) => "没有移动".to_string(),
                                (count, true) => format!("已复制 {count} 项"),
                                (count, false) => format!("已移入 {count} 项"),
                            },
                        );
                    }
                    Err(error) => {
                        log::warn!("native fence {fence_id}: 拖入失败: {error}");
                        native_toast(&worker, &fence_id, error);
                    }
                }
                native_refresh(&worker, &fence_id);
            });
        }
    });
    match hexbench_fence::NativeFences::start(sink) {
        Ok(host) => {
            log::info!("fence: 原生渲染层已启动");
            if let Ok(mut slot) = NATIVE_FENCES.lock() {
                *slot = Some(Arc::clone(&host));
            }
            Some(host)
        }
        Err(error) => {
            log::warn!("fence: 原生渲染层启动失败：{error}");
            None
        }
    }
}

pub(super) fn native_shutdown() {
    let host = NATIVE_FENCES.lock().ok().and_then(|mut slot| slot.take());
    if let Some(host) = host {
        host.shutdown();
        log::info!("fence: 原生渲染层已关闭");
    }
}

/// 原生菜单 / 标题双击只改配置；`save_fence_config` 会唤醒管理器线程重新落位，
/// 和设置页改同一份数据。
fn native_edit_fence(app: &AppHandle, id: &str, edit: impl FnOnce(&mut FenceSettings)) {
    let state = app.state::<AppState>();
    {
        let mut shared = state.shared.lock().unwrap_or_else(|e| e.into_inner());
        let Some(fence) = shared.config.desktop.fences.iter_mut().find(|f| f.id == id) else {
            return;
        };
        edit(fence);
    }
    if let Err(error) = save_fence_config(app) {
        log::warn!("fence {id}: 保存原生操作失败: {error}");
    }
}

/// 原生格子里的短提示（网页版 `showToast` 的对应物）：画在格子底部。
fn native_toast(_app: &AppHandle, id: &str, text: impl AsRef<str>) {
    let text = text.as_ref();
    if let Some(host) = NATIVE_FENCES.lock().ok().and_then(|slot| slot.clone()) {
        host.toast(id, text);
    }
    log::info!("native fence {id}: toast {text}");
}

/// 原生格子标题菜单「更换文件夹…」：弹系统目录选择，选完改绑定并重读。
fn native_change_folder(app: &AppHandle, id: &str) {
    use tauri_plugin_dialog::DialogExt;
    let handle = app.clone();
    let fence_id = id.to_string();
    handle
        .dialog()
        .file()
        .set_title("选择这个格子要显示的文件夹")
        .pick_folder(move |picked| {
            let Some(folder) =
                picked.and_then(|file| file.as_path().map(|path| path.to_string_lossy().to_string()))
            else {
                return;
            };
            let state = handle.state::<AppState>();
            let mut shared = state.shared.lock().unwrap_or_else(|e| e.into_inner());
            let desktop = &mut shared.config.desktop;
            let Some(fence) = desktop.fences.iter_mut().find(|fence| fence.id == fence_id) else {
                return;
            };
            if fence.path.eq_ignore_ascii_case(&folder) {
                return;
            }
            fence.path = folder;
            fence.kind = FenceKind::Folder;
            drop(shared);
            // 换目录后旧目录的浏览历史没有意义了。
            if let Ok(mut nav) = NATIVE_NAV.lock() {
                nav.retain(|state| state.id != fence_id);
            }
            if let Err(error) = save_fence_config(&handle) {
                log::warn!("native fence {fence_id}: 更换文件夹失败: {error}");
                native_toast(&handle, &fence_id, error);
                return;
            }
            native_refresh(&handle, &fence_id);
        });
}

/// 和网页版 `displayName` 一致：快捷方式不显示后缀。
fn fence_display_name(name: &str) -> String {
    let lower = name.to_lowercase();
    if lower.ends_with(".lnk") || lower.ends_with(".url") {
        name[..name.len() - 4].to_string()
    } else {
        name.to_string()
    }
}

/// 资源管理器的排序：数字按数值比（`图2 < 图10`）。网页版用 Intl.Collator
/// 的 `numeric: true`，这里给一个等价的小实现。
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let a: Vec<char> = a.to_lowercase().chars().collect();
    let b: Vec<char> = b.to_lowercase().chars().collect();
    let (mut i, mut j) = (0usize, 0usize);
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let si = i;
            while i < a.len() && a[i].is_ascii_digit() {
                i += 1;
            }
            let sj = j;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            let na: String = a[si..i].iter().collect();
            let nb: String = b[sj..j].iter().collect();
            let ta = na.trim_start_matches('0');
            let tb = nb.trim_start_matches('0');
            let order = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
            if order != Ordering::Equal {
                return order;
            }
        } else {
            let order = a[i].cmp(&b[j]);
            if order != Ordering::Equal {
                return order;
            }
            i += 1;
            j += 1;
        }
    }
    a.len().cmp(&b.len())
}

fn fence_extension(name: &str) -> String {
    match name.rfind('.') {
        Some(index) if index > 0 => name[index + 1..].to_lowercase(),
        _ => String::new(),
    }
}

/// 和 `src/fileview.ts` 的 `sortItems` 同一套规则（「使用频率」没有使用记录，
/// 按网页版的兜底走名字排序）。
fn sort_fence_items(items: &mut [LauncherItem], key: &str, direction: i32) {
    use std::cmp::Ordering;
    let dir = if direction < 0 { -1 } else { 1 };
    let flipped = |order: Ordering| if dir > 0 { order } else { order.reverse() };
    items.sort_by(|a, b| match key {
        "modified" => {
            let time = a.modified.cmp(&b.modified);
            if time == Ordering::Equal {
                natural_cmp(&a.name, &b.name)
            } else {
                flipped(time)
            }
        }
        _ => {
            if a.is_dir != b.is_dir {
                return if a.is_dir {
                    Ordering::Less
                } else {
                    Ordering::Greater
                };
            }
            let order = match key {
                "size" => a.size.cmp(&b.size),
                "type" => fence_extension(&a.name)
                    .cmp(&fence_extension(&b.name))
                    .then_with(|| natural_cmp(&a.name, &b.name)),
                _ => natural_cmp(&a.name, &b.name),
            };
            flipped(order)
        }
    });
}

/// 统一的路径比较形式：反斜杠、去掉末尾分隔符、不区分大小写。
fn native_norm_path(path: &str) -> String {
    path.replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

/// `path` 是不是 `root` 本身或它下面的一层（不允许借 `..` 跳出去）。
fn native_inside(path: &str, root: &str) -> bool {
    let child = native_norm_path(path);
    let parent = native_norm_path(root);
    if child.is_empty() || parent.is_empty() {
        return false;
    }
    child == parent || child.starts_with(&(parent + "\\"))
}

/// 这一格现在该读哪个目录：浏览历史停的那一层（仍然有效时），否则绑定目录。
fn native_nav_dir(fence: &FenceSettings) -> String {
    let root = fence.path.replace('/', "\\");
    if let Ok(mut nav) = NATIVE_NAV.lock() {
        if let Some(state) = nav.iter_mut().find(|state| state.id == fence.id) {
            if let Some(current) = state.entries.get(state.index).cloned() {
                if native_inside(&current, &root) && Path::new(&current).is_dir() {
                    return current;
                }
            }
            // 换绑了目录（或者旧目录被删）：整段历史作废，回到根。
            state.entries = vec![root.clone()];
            state.index = 0;
        }
    }
    root
}

/// 手势提示用：历史里还能往回 / 往前走的层数。
fn native_history_counts(fence: &FenceSettings) -> (usize, usize) {
    let root = fence.path.replace('/', "\\");
    if let Ok(nav) = NATIVE_NAV.lock() {
        if let Some(state) = nav.iter().find(|state| state.id == fence.id) {
            if state
                .entries
                .get(state.index)
                .map(|entry| native_inside(entry, &root))
                .unwrap_or(false)
            {
                return (state.index, state.entries.len().saturating_sub(state.index + 1));
            }
        }
    }
    (0, 0)
}

/// 从绑定目录到当前目录的每一层（不含根），和网页版的 crumbs 一致。
fn native_crumbs(root: &str, current: &str) -> Vec<hexbench_fence::Crumb> {
    let base = root.replace('/', "\\");
    let base = base.trim_end_matches('\\');
    let full = current.replace('/', "\\");
    let full = full.trim_end_matches('\\');
    if base.is_empty() || !native_inside(full, base) || native_norm_path(full) == native_norm_path(base) {
        return Vec::new();
    }
    let Some(rest) = full.get(base.len() + 1..) else {
        return Vec::new();
    };
    let mut acc = base.to_string();
    rest.split(['\\', '/'])
        .filter(|name| !name.is_empty())
        .map(|name| {
            acc.push('\\');
            acc.push_str(name);
            hexbench_fence::Crumb {
                name: name.to_string(),
                path: acc.clone(),
            }
        })
        .collect()
}

/// 让文件监听跟着格子当前看的目录走。根目录的监听是非递归的，进了子目录
/// 之后下面那一层的新建 / 删除得单独看，不然要等下次重开才会出现。
fn native_watch_dir(id: &str, dir: &str, root: &str) {
    let current = if native_norm_path(dir) == native_norm_path(root) {
        String::new()
    } else {
        dir.to_string()
    };
    if let Ok(mut slots) = FENCE_WATCH.lock() {
        let existing = slots
            .iter()
            .find(|(slot_id, _)| slot_id == id)
            .map(|(_, path)| path.clone());
        if existing.as_deref() != Some(current.as_str()) {
            slots.retain(|(slot_id, _)| slot_id != id);
            if !current.is_empty() {
                slots.push((id.to_string(), current));
            }
        }
    }
}

fn native_items(dir: &Path, sort_key: &str, sort_dir: i32) -> Vec<hexbench_fence::Item> {
    if dir.as_os_str().is_empty() {
        return Vec::new();
    }
    let mut raw = Vec::new();
    for_each_item(dir, false, |item| {
        raw.push(item);
        true
    });
    sort_fence_items(&mut raw, sort_key, sort_dir);
    raw.into_iter()
        .map(|item| hexbench_fence::Item {
            name: fence_display_name(&item.name),
            // Shell 的 SHParseDisplayName 只认反斜杠；老配置里可能存的是
            // `D:/xxx`，混着的路径会让右键菜单直接 E_INVALIDARG。
            path: item.path.replace('/', "\\"),
            is_dir: item.is_dir,
            modified: item.modified,
            size: if item.is_dir { 0 } else { item.size },
        })
        .collect()
}

/// 双击子文件夹：记下导航位置并立刻重读这一格。
fn native_navigate(app: &AppHandle, id: &str, path: String) {
    let desktop = desktop_snapshot(app);
    let Some(fence) = desktop.fences.iter().find(|fence| fence.id == id) else {
        return;
    };
    let root = fence.path.replace('/', "\\");
    let target = path.replace('/', "\\");
    if !native_inside(&target, &root) || !Path::new(&target).is_dir() {
        return;
    }
    if let Ok(mut nav) = NATIVE_NAV.lock() {
        if !nav.iter().any(|state| state.id == id) {
            nav.push(NativeNav {
                id: id.to_string(),
                entries: vec![root.clone()],
                index: 0,
            });
        }
        if let Some(state) = nav.iter_mut().find(|state| state.id == id) {
            if state.entries.is_empty() {
                state.entries.push(root.clone());
                state.index = 0;
            }
            let same = state
                .entries
                .get(state.index)
                .map(|entry| native_norm_path(entry) == native_norm_path(&target))
                .unwrap_or(false);
            if !same {
                // 从中间退回去之后又进新目录：后面的「前进」记录作废（和浏览器一致）。
                state.entries.truncate(state.index + 1);
                state.entries.push(target);
                // 最多记 50 层，太老的从头上丢掉。
                if state.entries.len() > 50 {
                    let drop = state.entries.len() - 50;
                    state.entries.drain(0..drop);
                }
                state.index = state.entries.len() - 1;
            }
        }
    }
    native_refresh(app, id);
}

/// 右键手势的「后退 / 前进」：在历史里挪一层再重读目录。
fn native_history_step(app: &AppHandle, id: &str, back: bool) {
    {
        let Ok(mut nav) = NATIVE_NAV.lock() else {
            return;
        };
        let Some(state) = nav.iter_mut().find(|state| state.id == id) else {
            return;
        };
        if back {
            if state.index == 0 {
                return;
            }
            state.index -= 1;
        } else {
            if state.index + 1 >= state.entries.len() {
                return;
            }
            state.index += 1;
        }
    }
    native_refresh(app, id);
}

fn native_frame(
    app: &AppHandle,
    desktop: &DesktopSettings,
    fence: &FenceSettings,
    generation: u64,
) -> hexbench_fence::Frame {
    let expanded = fence_expanded_rect(fence);
    let title = fence.title.trim();
    let root = fence.path.replace('/', "\\");
    let dir = native_nav_dir(fence);
    let (back_count, forward_count) = native_history_counts(fence);
    native_watch_dir(&fence.id, &dir, &root);
    let crumbs = native_crumbs(&root, &dir);
    hexbench_fence::Frame {
        id: fence.id.clone(),
        generation,
        title: if title.is_empty() {
            "格子".to_string()
        } else {
            title.to_string()
        },
        path: dir.clone(),
        root: root.clone(),
        crumbs,
        rect: [expanded.left, expanded.top, expanded.width(), expanded.height()],
        rolled: fence.rolled,
        zoom: fence.zoom,
        opacity: desktop.opacity,
        frosted: desktop.frosted,
        dark: ui_uses_dark_theme(app),
        items: native_items(Path::new(&dir), &fence.sort_key, fence.sort_dir),
        back_count,
        forward_count,
        is_bucket: fence.kind.is_bucket(),
        rule_count: fence.rules.len(),
        sort_key: fence.sort_key.clone(),
        sort_dir: fence.sort_dir,
        locked: fence.locked,
        list: fence.is_list(),
    }
}

/// 后台抽图标，按小批推给渲染线程。缓存命中的（网页版已经抽过）先到，
/// 没命中的才去问 Shell——两侧共用 `hexbench_core::icons` 的同一份缓存。
fn native_load_icons(
    host: Arc<hexbench_fence::NativeFences>,
    id: String,
    generation: u64,
    items: Vec<(String, bool)>,
) {
    thread::spawn(move || {
        let mut batch: Vec<(String, Option<PathBuf>)> = Vec::new();
        for (raw, is_dir) in items {
            let path = PathBuf::from(&raw);
            let mut key = hexbench_core::icons::cached_icon_key(&path).flatten();
            if key.is_none() {
                if let Some(_claim) = hexbench_core::icons::claim_extraction(&path) {
                    key = hexbench_core::icons::icon_key(&path, is_dir);
                } else {
                    // 别的线程正在抽同一张图：等它落盘，不重复问 Shell。
                    thread::sleep(Duration::from_millis(120));
                    key = hexbench_core::icons::cached_icon_key(&path).flatten();
                }
            }
            let file = key.as_deref().and_then(hexbench_core::icons::cache_file);
            batch.push((raw, file));
            if batch.len() >= 8 {
                host.set_icons(&id, generation, std::mem::take(&mut batch));
            }
        }
        if !batch.is_empty() {
            host.set_icons(&id, generation, batch);
        }
    });
}

pub(super) fn native_sync(
    app: &AppHandle,
    desktop: &DesktopSettings,
    fences: &[FenceSettings],
    host: &Arc<hexbench_fence::NativeFences>,
) {
    let generation = NATIVE_GEN.fetch_add(1, Ordering::Relaxed);
    let frames: Vec<hexbench_fence::Frame> = fences
        .iter()
        .map(|fence| native_frame(app, desktop, fence, generation))
        .collect();
    let icon_jobs: Vec<(String, Vec<(String, bool)>)> = frames
        .iter()
        .map(|frame| {
            (
                frame.id.clone(),
                frame
                    .items
                    .iter()
                    .map(|item| (item.path.clone(), item.is_dir))
                    .collect(),
            )
        })
        .collect();
    host.sync(frames);
    for (id, icons) in icon_jobs {
        if !icons.is_empty() {
            native_load_icons(Arc::clone(host), id, generation, icons);
        }
    }
}

/// 文件变化 / 设置变化后只刷新一格。
pub(super) fn native_refresh(app: &AppHandle, id: &str) {
    let Some(host) = NATIVE_FENCES.lock().ok().and_then(|slot| slot.clone()) else {
        return;
    };
    let desktop = desktop_snapshot(app);
    let Some(fence) = desktop.fences.iter().find(|fence| fence.id == id).cloned() else {
        return;
    };
    let generation = NATIVE_GEN.fetch_add(1, Ordering::Relaxed);
    let frame = native_frame(app, &desktop, &fence, generation);
    let icons: Vec<(String, bool)> = frame
        .items
        .iter()
        .map(|item| (item.path.clone(), item.is_dir))
        .collect();
    host.upsert(frame);
    if !icons.is_empty() {
        native_load_icons(host, id.to_string(), generation, icons);
    }
}
