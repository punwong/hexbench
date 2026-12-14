use super::snap_guides::GUIDES_LABEL;
use super::*;
#[cfg(debug_assertions)]
use super::{
    directory::launcher_move_into,
    file_actions::{
        launcher_clipboard_copy, launcher_icons, launcher_items, launcher_new_folder, launcher_paste,
        launcher_rename, launcher_undo,
    },
    launcher_window::now_millis,
    web_panel::{WEB_PANEL_OPEN, site_loaded, sync_web_side},
};

/// 文件区自检（仅 debug）：把面板真正调用的那组命令跑一遍，结果按行写进
/// `hexbench-selftest-out.txt`。用 `%TEMP%` 下的沙箱，不碰配置里的目录。
#[cfg(debug_assertions)]
fn selftest_launcher_files(app: &AppHandle) -> String {
    let mut out = String::new();
    let mut pass = 0usize;
    let mut fail = 0usize;
    macro_rules! check {
        ($name:expr, $ok:expr, $($detail:tt)*) => {{
            let ok = $ok;
            if ok { pass += 1; } else { fail += 1; }
            out += &format!(
                "files: {} {} — {}\n",
                if ok { "PASS" } else { "FAIL" },
                $name,
                format!($($detail)*)
            );
        }};
    }

    let raw = std::env::temp_dir().join(format!(
        "hexbench-fileset-{}-{}",
        std::process::id(),
        now_millis()
    ));
    if let Err(error) = std::fs::create_dir(&raw) {
        return format!("files: FAIL setup — {error}\n");
    }
    // `%TEMP%` 可能是 8.3 短路径，回收站里记的是长路径，统一成长路径。
    let base = std::fs::canonicalize(&raw).unwrap_or(raw);
    let base = match base.to_string_lossy().strip_prefix(r"\\?\") {
        Some(rest) => std::path::PathBuf::from(rest),
        None => base,
    };
    let sub = base.join("子目录");
    let cut_dest = base.join("剪切目标");
    let _ = std::fs::create_dir_all(&sub);
    let a = base.join("a.txt");
    let b = base.join("b.txt");
    let _ = std::fs::write(&a, "aaa");
    let _ = std::fs::write(&b, "bbb");
    let sub_b = sub.join("b.txt");
    let text = |path: &std::path::Path| std::fs::read_to_string(path).unwrap_or_default();
    let base_s = base.to_string_lossy().to_string();
    let sub_s = sub.to_string_lossy().to_string();
    let cut_s = cut_dest.to_string_lossy().to_string();

    let items = tauri::async_runtime::block_on(launcher_items(base_s.clone(), Some(false)));
    let names: Vec<String> = items.iter().map(|item| item.name.clone()).collect();
    check!(
        "listing",
        items.len() == 3 && items.first().is_some_and(|item| item.is_dir),
        "{names:?}（文件夹应排在前面）"
    );

    let made = launcher_new_folder(base_s.clone());
    check!(
        "new-folder",
        made.as_ref()
            .is_ok_and(|path| std::path::Path::new(path).is_dir()),
        "{made:?}"
    );
    let _ = launcher_undo(app.clone());
    check!(
        "undo-new-folder",
        made.as_ref()
            .is_ok_and(|path| !std::path::Path::new(path).exists()),
        "撤销后刚建的文件夹应消失"
    );

    let renamed = launcher_rename(a.to_string_lossy().to_string(), "改名.txt".into(), app.clone());
    let renamed_ok = renamed
        .as_ref()
        .map(|path| text(std::path::Path::new(path)) == "aaa")
        .unwrap_or(false);
    check!("rename", renamed_ok, "{renamed:?}");
    let _ = launcher_undo(app.clone());
    check!(
        "undo-rename",
        a.exists() && !base.join("改名.txt").exists(),
        "应改回 a.txt"
    );

    let moved = launcher_move_into(sub_s.clone(), vec![b.to_string_lossy().to_string()], app.clone());
    check!(
        "move",
        moved.as_ref().is_ok_and(|count| *count == 1) && sub_b.exists() && !b.exists(),
        "{moved:?}"
    );
    let _ = launcher_undo(app.clone());
    check!("undo-move", b.exists() && !sub_b.exists(), "应搬回原处");

    let _ = launcher_clipboard_copy(vec![b.to_string_lossy().to_string()], false);
    let pasted = launcher_paste(sub_s.clone(), app.clone());
    check!(
        "copy-paste",
        pasted.as_ref().is_ok_and(|count| *count == 1) && b.exists() && sub_b.exists(),
        "{pasted:?}"
    );

    let _ = std::fs::create_dir_all(&cut_dest);
    let cut_write = launcher_clipboard_copy(vec![b.to_string_lossy().to_string()], true);
    let readback = hexbench_core::shell_ops::clipboard_get_files();
    out += &format!(
        "files: INFO cut-write — {cut_write:?} readback={:?}\n",
        readback.as_ref().map(|(paths, cut)| (paths.len(), *cut))
    );
    let cut = launcher_paste(cut_s.clone(), app.clone());
    check!(
        "cut-paste",
        cut.as_ref().is_ok_and(|count| *count == 1) && !b.exists() && cut_dest.join("b.txt").exists(),
        "{cut:?}"
    );
    check!(
        "clipboard-cleared",
        hexbench_core::shell_ops::clipboard_get_files().is_none(),
        "剪切粘贴后剪贴板应清空"
    );

    let icon_path = cut_dest.join("b.txt").to_string_lossy().to_string();
    // 命令只把**缓存命中**的随返回值给出，没命中的在后台线程里抽、抽好发事件。
    // 所以这里叫一次，然后看后台有没有把图真的写进缓存（面板靠这个落盘的
    // PNG 走 hbicon:// 取图）。
    let _ = tauri::async_runtime::block_on(launcher_icons(app.clone(), vec![icon_path.clone()], None));
    let mut icon_ok = false;
    for _ in 0..20 {
        if let Some(Some(key)) = hexbench_core::icons::cached_icon_key(std::path::Path::new(&icon_path)) {
            if hexbench_core::icons::cache_file(&key)
                .is_some_and(|file| file.metadata().map(|meta| meta.len() > 0).unwrap_or(false))
            {
                icon_ok = true;
                break;
            }
        }
        thread::sleep(Duration::from_millis(150));
    }
    check!("icon", icon_ok, "文本文件应能从 Shell 拿到图标并写进缓存");

    // 资源管理器会隐藏隐藏/系统属性的项，面板跟它一致。
    let hidden_dir = base.join("隐藏检查");
    let _ = std::fs::create_dir_all(&hidden_dir);
    let _ = std::fs::write(hidden_dir.join("看得见.txt"), "x");
    let hidden_file = hidden_dir.join("藏起来.txt");
    let _ = std::fs::write(&hidden_file, "x");
    let _ = std::process::Command::new("attrib")
        .arg("+h")
        .arg(&hidden_file)
        .status();
    let hidden_items = tauri::async_runtime::block_on(launcher_items(
        hidden_dir.to_string_lossy().to_string(),
        Some(false),
    ));
    let hidden_names: Vec<String> = hidden_items.iter().map(|item| item.name.clone()).collect();
    check!(
        "hidden-filtered",
        hidden_items.len() == 1 && hidden_names[0] == "看得见.txt",
        "{hidden_names:?}（隐藏文件不应出现）"
    );
    let _ = std::process::Command::new("attrib")
        .arg("-h")
        .arg(&hidden_file)
        .status();

    // 重名弹出系统确认框，须在独立测试桌面人工验证替换、跳过和取消。

    // 大目录不再截断（面板那边是虚拟滚动 + 流式分页）。
    let many = base.join("很多");
    let _ = std::fs::create_dir_all(&many);
    for index in 0..1050 {
        let _ = std::fs::write(many.join(format!("f-{index:04}.txt")), "x");
    }
    let started = std::time::Instant::now();
    let many_items =
        tauri::async_runtime::block_on(launcher_items(many.to_string_lossy().to_string(), Some(false)));
    check!(
        "listing-no-truncation",
        many_items.len() == 1050,
        "1050 项应全部返回，实际 {} 项，耗时 {:?}",
        many_items.len(),
        started.elapsed()
    );

    let _ = std::fs::remove_dir_all(&base);
    out += &format!("files: SUMMARY pass={pass} fail={fail}\n");
    out
}

/// 调试自测通道（仅 debug 构建）：文件触发、结果写文件，不依赖屏幕坐标。
#[cfg(debug_assertions)]
pub(super) fn spawn_selftest(app: AppHandle) {
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(6));
        if !std::env::temp_dir().join("hexbench-selftest.txt").exists() {
            return;
        }
        let mut out = String::new();
        if let Some(window) = app.get_webview_window("launcher") {
            let _ = window.show();
            thread::sleep(Duration::from_millis(900));
            out += &format!(
                "panel size={:?} visible={:?}\n",
                window.inner_size(),
                window.is_visible()
            );
        } else {
            out += "panel missing\n";
        }
        match sync_web_side(&app, true) {
            Ok(()) => {
                for _ in 0..100 {
                    if site_loaded() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
                match web_window_handle() {
                    Some(web) => {
                        out += &format!("web size={:?} visible={:?}\n", web.inner_size(), web.is_visible())
                    }
                    None => out += "web missing\n",
                }
                out += &format!("site load_finished={}\n", site_loaded());
            }
            Err(error) => out += &format!("web err={error}\n"),
        }
        let _ = sync_web_side(&app, false);
        thread::sleep(Duration::from_millis(500));
        out += &format!(
            "after close web_open={}\n",
            WEB_PANEL_OPEN.load(Ordering::Relaxed)
        );
        out += &selftest_launcher_files(&app);
        let _ = std::fs::write(std::env::temp_dir().join("hexbench-selftest-out.txt"), out);
    });
}

/// 面板的界面自动化：把一段 JS 放进 `%TEMP%\hexbench-ui.js`，应用会在面板里
/// 执行它（只在 debug 构建里有），脚本用 `selftest_report` 把结果写回来。
///
/// 为什么不用系统级模拟点击：面板是 always_on_top 的小窗口，别的程序浮在上面
/// 时 `mouse_event` 打不到它；而 eval 直接在页面里派发 DOM 事件，测的就是前台
/// 真实的那些 handler。
pub(super) fn spawn_ui_eval(app: AppHandle) {
    if !cfg!(debug_assertions) {
        return;
    }
    thread::spawn(move || {
        let script_path = std::env::temp_dir().join("hexbench-ui.js");
        let probe_path = std::env::temp_dir().join("hexbench-probe.txt");
        loop {
            thread::sleep(Duration::from_millis(250));
            // 主线程卡死时 webview 也调不动，用文件触发 Rust 侧探针。
            if probe_path.exists() {
                let _ = std::fs::remove_file(&probe_path);
                probe_state(&app);
            }
            // 吸附参考线画布的界面自动化：它没有可见内容，出问题时只能这么看。
            let guides_script_path = std::env::temp_dir().join("hexbench-ui-guides.js");
            if guides_script_path.exists() {
                if let Ok(script) = std::fs::read_to_string(&guides_script_path) {
                    let _ = std::fs::remove_file(&guides_script_path);
                    match app.get_webview_window(GUIDES_LABEL) {
                        Some(window) => {
                            let _ = window.eval(&script);
                            log::info!(
                                "ui-eval: guides script injected url={:?} title={:?} visible={:?}",
                                window.url(),
                                window.title(),
                                window.is_visible()
                            );
                        }
                        None => log::warn!("ui-eval: guides window missing"),
                    }
                }
            }
            // 主设置窗口的界面自动化（桌面格子设置页这类）。
            let main_script_path = std::env::temp_dir().join("hexbench-ui-main.js");
            if main_script_path.exists() {
                if let Ok(script) = std::fs::read_to_string(&main_script_path) {
                    let _ = std::fs::remove_file(&main_script_path);
                    if let Some(window) = app.get_webview_window("main") {
                        let _ = window.eval(&script);
                        log::info!("ui-eval: main script injected");
                    }
                }
            }
            if !script_path.exists() {
                continue;
            }
            let Ok(script) = std::fs::read_to_string(&script_path) else {
                continue;
            };
            let _ = std::fs::remove_file(&script_path);
            let Some(window) = app.get_webview_window("launcher") else {
                log::warn!("ui-eval: launcher missing");
                continue;
            };
            let _ = window.show();
            let _ = window.eval(&script);
            log::info!("ui-eval: script injected ({} bytes)", script.len());
        }
    });
}

/// 主线程 id：OLE 拖放目标必须登记在这条线程上，因为它自己泵消息。
pub(super) static MAIN_THREAD_ID: AtomicU32 = AtomicU32::new(0);

/// 调试自测通道（仅 debug 构建）：拖放目标登记在哪条线程上。
///
/// OLE 规定调用 `RegisterDragDrop` 的线程必须自己泵消息，否则别的程序拖着东西
/// 经过这个窗口时会一直卡在 `DragEnter` —— 表现就是桌面往收纳盒里拖文件时整个
/// 拖拽冻住。每行末尾 `main=true` 才是对的。
#[tauri::command]
pub(super) async fn debug_drop_targets(app: AppHandle) -> Result<Vec<String>, String> {
    if !cfg!(debug_assertions) {
        return Err("disabled".to_string());
    }
    let main = MAIN_THREAD_ID.load(Ordering::Relaxed);
    let windows: Vec<(isize, String)> = app
        .webview_windows()
        .into_iter()
        .filter_map(|(label, window)| window.hwnd().ok().map(|hwnd| (hwnd.0 as isize, label)))
        .collect();
    let mut lines: Vec<String> = hexbench_core::drop_target::attach_report()
        .into_iter()
        .map(|(hwnd, route, registered, owner)| {
            let label = windows
                .iter()
                .find(|(handle, _)| *handle == route)
                .map(|(_, label)| label.as_str())
                .unwrap_or("-");
            format!(
                "label={label} hwnd={hwnd} route={route} registered_tid={registered} owner_tid={owner} main={} owner_match={}",
                registered == main,
                registered == owner
            )
        })
        .collect();
    lines.sort();
    Ok(lines)
}

/// 卡死诊断用：主线程回不回应、shared 锁有没有被占着。
///
/// 必须是 async 命令（跑在异步线程池上）——同步命令本身就在主线程上执行，
/// 主线程卡住时它连进来都进不来。
#[tauri::command]
pub(super) async fn debug_probe(app: AppHandle) -> String {
    if !cfg!(debug_assertions) {
        return String::new();
    }
    probe_state(&app)
}

/// 主线程 / 锁状态探针：结果写进 `%TEMP%\hexbench-debug.txt`。
///
/// 不依赖 webview：主线程卡住时 IPC 也回不来，只能从普通线程里问。
fn probe_state(app: &AppHandle) -> String {
    let lock_free = {
        let state = app.state::<AppState>();
        state.shared.try_lock().is_ok()
    };
    let path = std::env::temp_dir().join("hexbench-debug.txt");
    let _ = std::fs::write(&path, format!("lock_free={lock_free}\n"));
    // run_on_main_thread 自己就可能卡住（主线程不接消息时它会一直等），
    // 所以放到单独的线程里，结果再写进文件。
    let handle = app.clone();
    std::thread::spawn(move || {
        let (tx, rx) = std::sync::mpsc::channel();
        let sent = handle
            .run_on_main_thread(move || {
                let _ = tx.send(());
            })
            .is_ok();
        let main_ok = if sent {
            rx.recv_timeout(Duration::from_millis(1500)).is_ok()
        } else {
            false
        };
        let _ = std::fs::write(
            &path,
            format!("lock_free={lock_free}\nmain_responsive={main_ok}\n"),
        );
    });
    format!("lock_free={lock_free}")
}

/// 自检用：桌面图标切换 / 命中测试的探针。
#[tauri::command]
pub(super) async fn debug_desktop_icons(
    action: String,
    x: Option<i32>,
    y: Option<i32>,
) -> Result<String, String> {
    if !cfg!(debug_assertions) {
        return Err("disabled".to_string());
    }
    if action == "toggle" {
        hexbench_core::sys::toggle_desktop_icons()?;
        return Ok("toggled".to_string());
    }
    if action == "lists" {
        return Ok(hexbench_core::sys::debug_desktop_lists());
    }
    if action == "state" {
        return Ok(format!(
            "icons_hidden={}",
            hexbench_core::sys::desktop_icons_hidden()
        ));
    }
    let (x, y) = (x.unwrap_or(0), y.unwrap_or(0));
    Ok(format!(
        "at {x},{y} top={:?} desktop={} selected={} list_visible={}",
        hexbench_core::sys::top_class_at(x, y),
        hexbench_core::sys::is_desktop_at(x, y),
        hexbench_core::sys::desktop_selection_count(),
        hexbench_core::sys::desktop_list_visible()
    ))
}

/// 自检用：直接让一个文件对话框跳到指定文件夹（不走拖放，单独测识别 + 填路径 + 回车）。
#[tauri::command]
pub(super) async fn debug_navigate_dialog(hwnd: i64, folder: String) -> Result<String, String> {
    if !cfg!(debug_assertions) {
        return Err("disabled".to_string());
    }
    let dialog = hwnd as isize;
    if !hexbench_core::sys::is_file_dialog(dialog) {
        return Err("不是文件对话框".to_string());
    }
    hexbench_core::sys::navigate_file_dialog(dialog, std::path::Path::new(&folder))?;
    Ok(format!("ok hwnd={hwnd} folder={folder}"))
}

/// 自检用：把主窗口挪到另一个虚拟桌面 / 搬回当前桌面，并报告它落在哪。
#[tauri::command]
pub(super) async fn debug_main_desktop(action: String, app: AppHandle) -> Result<String, String> {
    if !cfg!(debug_assertions) {
        return Err("disabled".to_string());
    }
    let window = app
        .get_webview_window("main")
        .ok_or_else(|| "no main window".to_string())?;
    let hwnd = window.hwnd().map_err(|error| error.to_string())?.0 as isize;
    let mut out = format!(
        "hwnd={hwnd} on_current={:?}",
        hexbench_core::sys::window_on_current_desktop(hwnd)
    );
    match action.as_str() {
        "away" => {
            let other =
                hexbench_core::sys::other_desktop_id().ok_or_else(|| "no other desktop".to_string())?;
            let bytes: [u8; 16] = other
                .as_slice()
                .try_into()
                .map_err(|_| "bad desktop id".to_string())?;
            hexbench_core::sys::move_window_to_desktop(hwnd, &bytes)?;
        }
        "back" => hexbench_core::sys::move_window_to_current_desktop(hwnd)?,
        _ => return Ok(out),
    }
    thread::sleep(Duration::from_millis(350));
    out.push_str(&format!(
        " after={:?}",
        hexbench_core::sys::window_on_current_desktop(hwnd)
    ));
    Ok(out)
}

/// 原生格子的窗口清单：给自动化验证用（没有 WebView 页面可注入脚本）。
#[tauri::command]
pub(super) async fn debug_native_state(_app: AppHandle) -> String {
    if !cfg!(debug_assertions) {
        return String::new();
    }
    let host = NATIVE_FENCES.lock().ok().and_then(|slot| slot.clone());
    let mut out = format!(
        "mode=native count={}\n",
        host.as_ref().map(|host| host.hwnds().len()).unwrap_or(0)
    );
    if let Some(host) = host {
        for (index, hwnd) in host.hwnds().into_iter().enumerate() {
            let rect = hexbench_core::sys::window_rect(hwnd);
            out.push_str(&format!(
                "#{index} hwnd={hwnd} visible={} topmost={} behind_desktop={} rect={:?}\n",
                hexbench_core::sys::window_visible(hwnd),
                hexbench_core::sys::is_topmost(hwnd),
                hexbench_core::sys::behind_desktop(hwnd),
                rect.map(|rect| (rect.left, rect.top, rect.width(), rect.height())),
            ));
        }
    }
    out
}

/// 原生重绘压测：和 proto 的 `--bench` 同一套方法（滚轮滚动 + 悬停高亮）。
#[tauri::command]
pub(super) async fn debug_native_bench(app: AppHandle, frames: Option<usize>) -> String {
    if !cfg!(debug_assertions) {
        return String::new();
    }
    tauri::async_runtime::spawn_blocking(move || {
        let host = NATIVE_FENCES.lock().ok().and_then(|slot| slot.clone());
        let Some(host) = host else {
            return "mode=webview (no native host)".to_string();
        };
        let desktop = desktop_snapshot(&app);
        let Some(fence) = desktop.fences.iter().find(|fence| fence.visible) else {
            return "no visible fence".to_string();
        };
        let frames = frames.unwrap_or(600);
        match host.bench(&fence.id, frames) {
            Some(bench) => format!(
                "mode=native fence={} frames={} avg={:.0}us p50={}us p95={}us max={}us",
                fence.id, bench.frames, bench.avg_us, bench.p50_us, bench.p95_us, bench.max_us
            ),
            None => "bench failed (no items?)".to_string(),
        }
    })
    .await
    .unwrap_or_else(|error| error.to_string())
}

/// 原生格子的拖放落点自检：按 OLE 回调同一份口径算一次（只算不搬）。
///
/// `x` / `y` 是窗口客户区的物理像素，和拖放回调拿到的是同一套坐标。滚动格子
/// 之后调用它，返回的应该就是此刻压在那个点下的文件夹——滚动后拖放落错目录
/// 的回归测试靠这个。
#[tauri::command]
pub(super) async fn debug_native_drop_target(id: String, x: i32, y: i32) -> String {
    if !cfg!(debug_assertions) {
        return String::new();
    }
    let host = NATIVE_FENCES.lock().ok().and_then(|slot| slot.clone());
    let Some(host) = host else {
        return "mode=none".to_string();
    };
    match host.drop_target(&id, x as f32, y as f32) {
        Some(dest) => format!("dest={dest}"),
        None => "dest=".to_string(),
    }
}

/// 界面自动化脚本的回报通道。只在 debug 构建里写文件。
#[tauri::command]
pub(super) fn selftest_report(text: String) -> Result<(), String> {
    if !cfg!(debug_assertions) {
        return Err("disabled".to_string());
    }
    use std::io::Write;
    let path = std::env::temp_dir().join("hexbench-ui-out.txt");
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|error| error.to_string())?;
    writeln!(file, "{text}").map_err(|error| error.to_string())
}
