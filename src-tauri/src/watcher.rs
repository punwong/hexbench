use super::launcher_window::hide_launcher;
use super::native_fences::native_refresh;
use super::rules::mark_rules_dirty;
use super::*;

/// 监听映射文件夹的变化：文件系统事件驱动，空闲时零开销。
/// 格子当前浏览的子目录（id → 路径）。watcher 除了根目录，也要跟着这一层，
/// 不然进了子文件夹之后拖进去的文件不会立刻出现。
pub(super) static FENCE_WATCH: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// 格子进入 / 退出子目录时更新。传空路径 = 只看根目录。
/// 列目录对「不存在」和「空目录」都给空列表；界面靠这个区分该显示
/// 「这里是空的」还是「文件夹不在了」。
#[tauri::command]
pub(super) fn fence_path_exists(path: String) -> bool {
    !path.trim().is_empty() && PathBuf::from(path).is_dir()
}

#[tauri::command]
pub(super) fn fence_watch_path(id: String, path: String) {
    if let Ok(mut slots) = FENCE_WATCH.lock() {
        slots.retain(|(slot_id, _)| *slot_id != id);
        if !path.trim().is_empty() {
            slots.push((id, path));
        }
    }
}

/// 面板当前浏览的目录：前端在导航时告诉后端，watcher 把它一起监听，
/// 否则停在子目录里时，外部程序往这里增删文件面板不会刷新。
static LAUNCHER_WATCH_DIR: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

#[tauri::command]
pub(super) fn launcher_watch_dir(path: Option<String>) {
    let mut slot = LAUNCHER_WATCH_DIR
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *slot = path.filter(|value| !value.trim().is_empty()).map(PathBuf::from);
}

pub(super) fn spawn_launcher_watcher(app: AppHandle) {
    thread::spawn(move || {
        use notify::{RecursiveMode, Watcher};
        use std::sync::mpsc::RecvTimeoutError;

        type Session = (
            notify::RecommendedWatcher,
            std::sync::mpsc::Receiver<notify::Result<notify::Event>>,
        );
        // 监听「根目录 + 所有常用文件夹」：任意一处变化都让面板刷新。
        let mut current: Vec<PathBuf> = Vec::new();
        // 有目录没挂上（盘不在 / 权限不够）时，隔一会儿再试一次。
        let mut retry_at: Option<Instant> = None;
        // 监听器和它的接收端必须一起活着：丢了监听器就等于丢了监听。
        let mut session: Option<Session> = None;

        loop {
            let wanted = {
                let state = app.state::<AppState>();
                let shared = state
                    .shared
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let mut list: Vec<PathBuf> = Vec::new();
                let root = shared.config.launcher.root.clone();
                if !root.trim().is_empty() {
                    list.push(PathBuf::from(root));
                }
                for folder in &shared.config.launcher.folders {
                    if !folder.trim().is_empty() {
                        list.push(PathBuf::from(folder));
                    }
                }
                // 面板当前浏览的子目录也算一处。
                if let Ok(slot) = LAUNCHER_WATCH_DIR.lock() {
                    if let Some(dir) = slot.as_ref() {
                        list.push(dir.clone());
                    }
                }
                // 桌面格子绑定的文件夹也一起看：拖进去的文件要立刻出现在格子里。
                for fence in &shared.config.desktop.fences {
                    if !fence.path.trim().is_empty() {
                        list.push(PathBuf::from(&fence.path));
                    }
                    // 整理规则的来源目录（桌面 / 下载…）：一有变化就自动收。
                    for rule in &fence.rules {
                        if !rule.enabled {
                            continue;
                        }
                        for source in &rule.sources {
                            if !source.trim().is_empty() {
                                list.push(PathBuf::from(source.trim()));
                            }
                        }
                    }
                }
                // 格子当前进到的子目录。
                if let Ok(slots) = FENCE_WATCH.lock() {
                    for (_, path) in slots.iter() {
                        if !path.trim().is_empty() {
                            list.push(PathBuf::from(path));
                        }
                    }
                }
                list
            };

            if wanted != current {
                session = None;
                let (sender, rx) = std::sync::mpsc::channel();
                let mut watched: Vec<PathBuf> = Vec::new();
                if let Ok(mut created) = notify::recommended_watcher(move |event| {
                    let _ = sender.send(event);
                }) {
                    for directory in &wanted {
                        if directory.is_dir() && created.watch(directory, RecursiveMode::NonRecursive).is_ok()
                        {
                            watched.push(directory.clone());
                        }
                    }
                    if !watched.is_empty() {
                        log::info!("launcher: watching {} directory(ies)", watched.len());
                        session = Some((created, rx));
                    }
                }
                // 只记「真正挂上」的那些：没挂上的（盘不在、权限不够）要重试，
                // 否则盘回来之后这个目录再也不会自动刷新。
                let missing = watched.len() != wanted.len();
                current = wanted;
                retry_at = missing.then(|| Instant::now() + Duration::from_secs(15));
            } else if retry_at.is_some_and(|at| Instant::now() >= at) {
                // 到点了：清掉「已监视」的记录，下一轮按 wanted 重新挂一遍。
                current.clear();
                retry_at = None;
            }

            match session.as_ref() {
                Some((_watcher, rx)) => match rx.recv_timeout(Duration::from_millis(500)) {
                    Ok(Ok(first)) => {
                        // 解压 / 批量复制会连发几百个事件，合并成一次刷新。
                        let mut changed: Vec<PathBuf> = first.paths.clone();
                        thread::sleep(Duration::from_millis(250));
                        while let Ok(Ok(next)) = rx.try_recv() {
                            changed.extend(next.paths);
                        }
                        // 落进某个格子的根目录（或它下面的路径）就只通知那一格。
                        let fences = {
                            let state = app.state::<AppState>();
                            let shared = state
                                .shared
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            shared.config.desktop.fences.clone()
                        };
                        // 同一次变化可能同时命中「根目录」和「当前子目录」两条规则：
                        // 记下已经刷过的格子，一格只刷一次。
                        let mut refreshed: Vec<String> = Vec::new();
                        for fence in fences {
                            let root = fence.path.replace('\\', "/").to_lowercase();
                            let hit = changed.iter().any(|path| {
                                let text = path.to_string_lossy().replace('\\', "/").to_lowercase();
                                text == root || text.starts_with(&format!("{root}/"))
                            });
                            if hit {
                                let _ = app.emit_to(
                                    format!("fence-{}", fence.id),
                                    "fence-changed",
                                    serde_json::json!({ "path": fence.path }),
                                );
                                // 原生格子没有页面自己刷新，watcher 直接推新内容。
                                // 根目录和「当前子目录」两条规则可能同时命中：只刷一次。
                                if !refreshed.contains(&fence.id) {
                                    refreshed.push(fence.id.clone());
                                    native_refresh(&app, &fence.id);
                                }
                            }
                        }
                        // 格子正在看的子目录：变化就让它自己刷新（前端只认事件，
                        // 再按当前路径重新列一遍）。
                        let slots = FENCE_WATCH.lock().map(|slots| slots.clone()).unwrap_or_default();
                        for (id, watched) in slots {
                            let watched = watched.replace('\\', "/").to_lowercase();
                            if watched.is_empty() {
                                continue;
                            }
                            let hit = changed.iter().any(|path| {
                                let text = path.to_string_lossy().replace('\\', "/").to_lowercase();
                                text == watched || text.starts_with(&format!("{watched}/"))
                            });
                            if hit {
                                let _ = app.emit_to(
                                    format!("fence-{id}"),
                                    "fence-changed",
                                    serde_json::json!({ "path": watched }),
                                );
                                if !refreshed.contains(&id) {
                                    refreshed.push(id.clone());
                                    native_refresh(&app, &id);
                                }
                            }
                        }
                        // 规则盒的来源目录有变化：等安静下来再按规则收。
                        mark_rules_dirty(&app, &changed);
                        let _ = app.emit("launcher-changed", ());
                    }
                    Ok(Err(_)) | Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {
                        session = None;
                        current.clear();
                    }
                },
                None => thread::sleep(Duration::from_millis(500)),
            }
        }
    });
}

/// 面板里按 Esc：前端喊一声，这里收起来。
#[tauri::command]
pub(super) fn dismiss_launcher(app: AppHandle) {
    hide_launcher(&app, "dismiss");
}
