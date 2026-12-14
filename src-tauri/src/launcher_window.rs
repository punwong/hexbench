use super::web_panel::{
    LAUNCHER_WEB_MODE, SITE_WEBVIEW, WEB_PANEL_OPEN, close_site_window, place_site_window, place_web_window,
    reflow_site_page, store_current_web_geometry, store_panel_size, sync_web_side, web_enabled_at,
    web_window_handle,
};
use super::*;

/// 呼出面板：一个窗口装「分类侧栏 + 文件区」。
///
/// 懒创建、之后常驻隐藏：呼出要的是「按一下就出」，重建 WebView2 要几百毫秒，
/// 手感立刻垮掉。第一次呼出慢一点，之后只是一次 show。
/// 拖拽一开始就把文件列表记下来：光标进入面板后 OLE 就不再发事件了，
/// 只能自己盯着光标，松手时若还在面板里就当成落在这里（光标拖出去再拖回来也一样）。
static DRAG_WATCHING: AtomicBool = AtomicBool::new(false);
/// 拖拽被取消过（按 Esc）：系统会在光标**还在面板里**的时候发一次 DragLeave。
/// 不记下来的话，接着松开左键会被盯光标的线程当成有效落点，文件在用户已经
/// 取消的情况下真的被移走。
pub(super) static DRAG_CANCELLED: AtomicBool = AtomicBool::new(false);

/// 光标此刻是否落在可见的面板里（物理像素比较）。
pub(super) fn cursor_inside_launcher(app: &AppHandle) -> bool {
    let Some(window) = app.get_webview_window("launcher") else {
        return false;
    };
    if !panel_visible(&window).unwrap_or(false) {
        return false;
    }
    let (Ok(position), Ok(size)) = (window.outer_position(), window.inner_size()) else {
        return false;
    };
    let (x, y) = hexbench_core::sys::cursor_position();
    x >= position.x
        && y >= position.y
        && x < position.x + size.width as i32
        && y < position.y + size.height as i32
}

/// 外部拖拽期间盯光标：自己每 25ms 看一次光标在哪，不靠系统的拖放事件。
///
/// 系统只在光标进出窗口时各发一次事件，光标拖出面板再拖回来时这条路上
/// 不一定齐全；从面板自己的拖放目标收到「拖进来了」就开始盯，直到松手，
/// 界面才能一直跟着光标切换、也才落得准。
pub(super) fn watch_external_drag(app: AppHandle, paths: Vec<String>) {
    if DRAG_WATCHING.swap(true, Ordering::SeqCst) {
        return;
    }
    DRAG_CANCELLED.store(false, Ordering::SeqCst);
    // 和面板内部的拖拽一样，交给界面的坐标用客户区坐标。
    let hwnd = app
        .get_webview_window("launcher")
        .and_then(|window| window.hwnd().ok())
        .map(|handle| handle.0 as isize);
    thread::spawn(move || {
        let mut last_inside = false;
        loop {
            // 25ms 一次：拖拽时界面靠它判断指着哪一行，慢了看着就像「跟不上手」。
            thread::sleep(Duration::from_millis(25));
            let (x, y) = hexbench_core::sys::cursor_position();
            let (client_x, client_y) = match hwnd {
                Some(hwnd) => hexbench_core::sys::screen_to_client(hwnd, x, y),
                None => (x, y),
            };
            let frame = app.get_webview_window("launcher").and_then(|window| {
                if !window.is_visible().unwrap_or(false) {
                    return None;
                }
                let position = window.outer_position().ok()?;
                let size = window.inner_size().ok()?;
                Some((position.x, position.y, size.width as i32, size.height as i32))
            });
            let inside = match frame {
                Some((left, top, width, height)) => {
                    x >= left && y >= top && x < left + width && y < top + height
                }
                None => false,
            };
            if inside != last_inside {
                last_inside = inside;
                let _ = if inside {
                    app.emit_to(
                        "launcher",
                        "launcher-drag-pos",
                        serde_json::json!({ "x": client_x, "y": client_y }),
                    )
                } else {
                    app.emit_to("launcher", "launcher-drag-leave", ())
                };
            } else if inside {
                let _ = app.emit_to(
                    "launcher",
                    "launcher-drag-pos",
                    serde_json::json!({ "x": client_x, "y": client_y }),
                );
            }
            if !hexbench_core::sys::left_button_down() {
                // 松手：还在面板里就是落在这里了（没有文件列表（拖的不是文件）
                // 就只收起落点提示）。取消过的拖拽（Esc）不算落点——那时系统
                // 已经发过 DragLeave、光标却还在面板里，再照常落下去就是把
                // 用户取消掉的文件移走。
                let cancelled = DRAG_CANCELLED.swap(false, Ordering::SeqCst);
                if inside && !paths.is_empty() && !cancelled {
                    let _ = app.emit(
                        "launcher-dropped",
                        serde_json::json!({
                            "x": client_x,
                            "y": client_y,
                            "paths": paths,
                            "copy": hexbench_core::sys::ctrl_down(),
                        }),
                    );
                } else {
                    let _ = app.emit_to("launcher", "launcher-drag-leave", ());
                }
                break;
            }
        }
        DRAG_WATCHING.store(false, Ordering::SeqCst);
    });
}
pub(super) fn build_launcher(app: &AppHandle) -> Option<tauri::WebviewWindow> {
    let started = Instant::now();
    // 这个窗口可能是在别的线程上创建的，拖放目标注册要求那线程也初始化过 OLE，
    // 否则外部拖进来的文件会被系统交给主窗口，而不是这里。
    hexbench_core::sys::init_ole();
    // 新窗口就是全新的前端状态（网页没了、视图回到文件），
    // 竖版标志必须跟着清掉，否则会出现「竖版空壳」。
    LAUNCHER_WEB_MODE.store(false, Ordering::Relaxed);
    let built = WebviewWindowBuilder::new(app, "launcher", WebviewUrl::App("launcher.html".into()))
        .title("HexBench 快捷面板")
        .additional_browser_args(WEBVIEW_ARGS)
        .inner_size(780.0, 500.0)
        .min_inner_size(520.0, 320.0)
        .decorations(false)
        .resizable(true)
        .zoom_hotkeys_enabled(false)
        // 透明窗口 + 改尺寸是已知坏组合（issue #13906、PR #16192）：
        // 页面会错位/溢出，窗口尺寸也可能不生效。圆角改用 DWM 设置。
        .transparent(false)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .visible(false)
        .build()
        .map_err(|error| {
            log::warn!("launcher: build failed: {error}");
            error
        })
        .ok();
    if let Some(window) = &built {
        // Tauri 只在先建的那个 webview 上登记拖放目标，面板是后建的，得自己挂一个，
        // 否则外部拖进来的文件系统根本不会通知我们。
        match window.hwnd() {
            Ok(hwnd) => {
                // 面板是工具窗口，系统默认不给圆角；显式要一个和设置窗口一样的。
                hexbench_core::sys::round_window_corners(hwnd.0 as isize);
                let app = app.clone();
                let late_app = app.clone();
                let main_app = app.clone();
                let raw = hwnd.0 as isize;
                // OLE 的拖放回调只发到「注册目标的那条线程」，而那条线程必须有消息循环。
                // 面板窗口属于主线程，这里却站在建窗的 worker 线程上；直接注册的话，
                // 资源管理器拖进来时 DragEnter 会一直等一条从不泵消息的线程——表现就是
                // 鼠标拖着文件悬在面板上，整个拖拽卡死。所以注册排到主线程去做。
                let _ = main_app.run_on_main_thread(move || {
                    let attached = hexbench_core::drop_target::attach(
                        raw,
                        Box::new(move |event| {
                            use hexbench_core::drop_target::DropEvent;
                            let mut effect = None;
                            match event {
                                DropEvent::Enter { paths, x, y, .. } => {
                                    // 拖拽期间自己盯光标，不靠系统的进出事件：光标拖出面板
                                    // 再拖回来，这条路上事件不一定齐全（离开发了、回来没发），
                                    // 界面就会一直停在上一次的位置。进了面板就开始盯，
                                    // 松手时它自己收尾。
                                    let list: Vec<String> = paths
                                        .iter()
                                        .map(|path| path.to_string_lossy().to_string())
                                        .collect();
                                    log::info!("launcher: drag entered with {} item(s)", list.len());
                                    watch_external_drag(app.clone(), list);
                                    let _ = app.emit_to(
                                        "launcher",
                                        "launcher-drag-pos",
                                        serde_json::json!({ "x": x, "y": y }),
                                    );
                                }
                                DropEvent::Over { x, y, .. } => {
                                    let _ = app.emit_to(
                                        "launcher",
                                        "launcher-drag-pos",
                                        serde_json::json!({ "x": x, "y": y }),
                                    );
                                }
                                DropEvent::Leave => {
                                    // 光标还在面板里就收到 Leave：按 Esc 取消了拖拽。
                                    if cursor_inside_launcher(&app) {
                                        DRAG_CANCELLED.store(true, Ordering::SeqCst);
                                    }
                                    let _ = app.emit_to("launcher", "launcher-drag-leave", ());
                                }
                                DropEvent::Drop { paths, x, y, keys } => {
                                    // 光标要和真实行为一致：按住 Ctrl 是复制，否则是移动。
                                    effect = Some(if keys & 0x0008 != 0 { 1 } else { 2 });
                                    let list: Vec<String> = paths
                                        .iter()
                                        .map(|path| path.to_string_lossy().to_string())
                                        .collect();
                                    log::info!("launcher: dropped {} item(s)", list.len());
                                    let _ = app.emit(
                                        "launcher-dropped",
                                        serde_json::json!({
                                            "x": x,
                                            "y": y,
                                            "paths": list,
                                            // MK_CONTROL = 0x0008：按住 Ctrl 是复制。
                                            "copy": keys & 0x0008 != 0,
                                        }),
                                    );
                                }
                            }
                            // 面板里的落点由网页那侧决定；光标要和真实行为一致：
                            // 按住 Ctrl 是复制，否则是移动。
                            effect
                        }),
                    );
                    match attached {
                        Ok(()) => log::info!("launcher: drop target registered"),
                        Err(error) => log::warn!("launcher: drop target failed: {error}"),
                    }
                });
                // WebView2 的子窗口是异步创建的：稍后再扫一遍补挂（同样在主线程上）。
                let late = late_app;
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(900));
                    let retry = late.clone();
                    let _ = late.run_on_main_thread(move || {
                        if let Some(window) = retry.get_webview_window("launcher") {
                            if let Ok(hwnd) = window.hwnd() {
                                match hexbench_core::drop_target::attach_more(hwnd.0 as isize) {
                                    Ok(()) => log::info!("launcher: drop target re-scanned"),
                                    Err(error) => {
                                        log::warn!("launcher: re-scan failed: {error}")
                                    }
                                }
                            }
                        }
                    });
                });
            }
            Err(error) => log::warn!("launcher: no hwnd: {error}"),
        }
    }
    // 面板缩放时，网页窗口里的子 WebView 会错位（表现为半边空白）。
    // 缩放结束后按网页窗口当前尺寸重排一次。
    if let Some(window) = &built {
        let probe = window.clone();
        window.on_window_event(move |event| {
            if !matches!(event, tauri::WindowEvent::Resized(_)) {
                return;
            }
            let handle = probe.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(220));
                let app = handle.app_handle();
                if let Some(web) = web_window_handle() {
                    if web.is_visible().unwrap_or(false) {
                        let scale = web.scale_factor().unwrap_or(1.0);
                        if let Ok(size) = web.inner_size() {
                            reflow_site_page(app, size.width as f64 / scale, size.height as f64 / scale);
                        }
                    }
                }
            });
        });
    }

    match built {
        Some(_) => log::info!("launcher: built in {} ms", started.elapsed().as_millis()),
        None => log::warn!("launcher: build failed"),
    }
    built
}

/// 面板出现在鼠标所在那块屏幕：水平居中、垂直偏上，就是命令面板该在的位置。
pub(super) fn place_launcher(window: &tauri::WebviewWindow, follow_cursor: bool, size_percent: (u32, u32)) {
    let (cursor_x, cursor_y) = hexbench_core::sys::cursor_position();
    let area = hexbench_core::sys::work_area_at(cursor_x, cursor_y);
    // 拖过就按拖出来的尺寸；否则按百分比。
    let saved_size = {
        let state = window.state::<AppState>();
        let shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let launcher = &shared.config.launcher;
        (launcher.panel_remember_size
            && launcher.panel_w > 0
            && launcher.panel_pct_w == launcher.width_percent.clamp(10, 100)
            && launcher.panel_pct_h == launcher.height_percent.clamp(10, 100))
        .then_some((launcher.panel_w, launcher.panel_h))
    };

    // 尺寸按工作区的百分比算，换显示器也不会一下子占满或小得没法用。
    let (width, height) = match saved_size {
        // 记下来的尺寸是逻辑像素（store_panel_size 里除过缩放）；下面是
        // PhysicalSize，先乘回这块屏的缩放。以前直接当物理值用，125% / 150%
        // 下每呼出一次就小一圈，最后缩到最小尺寸。
        Some((saved_w, saved_h)) => {
            let scale = scale_at_cursor(window.app_handle());
            (
                (saved_w as f64 * scale).round() as i32,
                (saved_h as f64 * scale).round() as i32,
            )
        }
        None => match area {
            Some((left, top, right, bottom)) => {
                let width = ((right - left) * size_percent.0 as i32 / 100).clamp(520, 1400);
                let height = ((bottom - top) * size_percent.1 as i32 / 100).clamp(320, 1100);
                (width, height)
            }
            None => (780, 500),
        },
    };
    let _ = window.set_size(tauri::PhysicalSize::new(width as u32, height as u32));
    let (mut x, mut y) = match area {
        Some(_) if follow_cursor => {
            // 贴着鼠标：面板中心落在光标上。
            (cursor_x - width / 2, cursor_y - height / 2)
        }
        Some((left, top, right, bottom)) => (
            left + ((right - left) - width) / 2,
            top + ((bottom - top) - height) / 3,
        ),
        None => (cursor_x - width / 2, cursor_y - height / 2),
    };
    // 无论哪种模式，都不让它跑出工作区。
    if let Some((left, top, right, bottom)) = area {
        x = x.clamp(left, (right - width).max(left));
        y = y.clamp(top, (bottom - height).max(top));
    }
    let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
}

/// 面板显示时刻（毫秒）。「失焦即隐藏」需要一个宽限期：show 和抢焦点都是
/// 异步的，刚显示那一刻还没拿到焦点，失焦事件会先到，窗口就会被立刻收起。
pub(super) static LAUNCHER_SHOWN_AT: AtomicU64 = AtomicU64::new(0);

/// 右键菜单弹出时面板会短暂失去焦点，那期间不能自动收起。
pub(super) static LAUNCHER_MENU_OPEN: AtomicBool = AtomicBool::new(false);
/// 触发区预览（overlay）的编号：只有最新一次预览的定时器有权收起它。
pub(super) static OVERLAY_GEN: AtomicU64 = AtomicU64::new(0);

/// 面板现在浏览到哪个文件夹：中转站可以进子目录，拖进来的文件就放进这里。
pub(super) static LAUNCHER_DROP_TARGET: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// 呼出面板之前的前台窗口。收藏里的「发送」要收起面板、把焦点还回去再输入文字，
/// 所以只能在**面板显示之前**记：那一刻前台窗口才是用户真正想输入的地方。
pub(super) static LAUNCHER_RETURN: std::sync::Mutex<Option<isize>> = std::sync::Mutex::new(None);

/// 记下「呼出面板前的前台窗口」。自己的窗口（面板、内置网页）不能当目标，
/// 否则发送时会把文字打回面板自己。
fn capture_launcher_return() {
    let usable = hexbench_core::sys::foreground_hwnd().filter(|hwnd| {
        hexbench_core::sys::window_valid(*hwnd)
            && hexbench_core::sys::window_visible(*hwnd)
            && !hexbench_core::sys::hwnd_is_current_process(*hwnd)
    });
    log::debug!("launcher: return target = {usable:?}");
    if let Ok(mut slot) = LAUNCHER_RETURN.lock() {
        *slot = usable;
    }
}

/// 配置是在日志系统起来之前读的，来源先存着，等 setup 里再报。
pub(super) static LOAD_SOURCE: std::sync::OnceLock<hexbench_core::config::LoadSource> =
    std::sync::OnceLock::new();

pub(super) fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 面板的呼出外观：是否贴着鼠标 + 尺寸百分比。
pub(super) fn launcher_appearance(app: &AppHandle) -> (bool, (u32, u32)) {
    let shared = app.state::<AppState>();
    let shared = shared
        .shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let launcher = &shared.config.launcher;
    (
        launcher.follow_cursor,
        (
            launcher.width_percent.clamp(25, 80),
            launcher.height_percent.clamp(30, 80),
        ),
    )
}
/// 面板**真实**的可见状态（直接问 Win32）。
///
/// tao 内部缓存了一份 VISIBLE 标志，`is_visible()` 读的是那份缓存。只要有人在
/// 它背后改过窗口显示状态，缓存就和真实窗口对不上，之后它的 `show()`/`hide()`
/// 会因为「标志没变化」直接空转：按热键毫无反应、面板再也呼不出来。
pub(super) fn panel_visible(window: &tauri::WebviewWindow) -> Option<bool> {
    window
        .hwnd()
        .ok()
        .map(|hwnd| hexbench_core::sys::window_visible(hwnd.0 as isize))
}

pub(super) fn reveal_launcher(window: &tauri::WebviewWindow, appearance: (bool, (u32, u32))) {
    let started = Instant::now();
    op(1);
    place_launcher(window, appearance.0, appearance.1);
    op(0);
    LAUNCHER_SHOWN_AT.store(now_millis(), Ordering::Relaxed);
    // 网页模式下窗口是竖版的：这时候再按配置的 50%×50% 摆一次，
    // 网页仍按竖版矩形挂着，两边尺寸对不上就是「排版错位」。
    op(2);
    let _ = window.show();
    op(0);
    let after_show = started.elapsed();
    // show() 可能是空转的（tao 的可见性缓存被别的代码弄乱了）。这里核对
    // 真实窗口状态，没出来就直接显示一次，把真实状态和缓存重新对齐。
    if panel_visible(window) == Some(false) {
        log::warn!("launcher: show() 没生效，直接纠正窗口显示状态");
        if let Ok(hwnd) = window.hwnd() {
            hexbench_core::sys::show_window(hwnd.0 as isize);
        }
    }
    // 面板窗口是常驻的：页面只在第一次加载时播 CSS 动画。每次呼出都告诉
    // 前端一声，入场动效才每次都播（不播也不影响功能）。
    let _ = window.app_handle().emit("launcher-shown", ());
    // 每次呼出都同步一次主题：设置里改了颜色，常驻窗口要跟上。
    op(3);
    push_theme_to_windows(window.app_handle());
    op(0);
    // 设置里开了内置网页：把预建好的网页窗口摆到右侧并显示
    // （只 show，不在这里创建窗口——运行中建窗口会卡住面板）。
    let mut web_ms = 0u128;
    {
        let app = window.app_handle();
        let enabled = {
            let state = app.state::<AppState>();
            let shared = state
                .shared
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            shared.config.launcher.web_enabled && !shared.config.launcher.sites.is_empty()
        };
        if enabled {
            if let Some(web) = web_window_handle() {
                let before = started.elapsed();
                op(4);
                place_web_window(app, &web);
                op(0);
                op(5);
                let _ = web.show();
                op(0);
                WEB_PANEL_OPEN.store(true, Ordering::Relaxed);
                web_ms = started.elapsed().saturating_sub(before).as_millis();
            }
        }
    }
    op(6);
    let _ = window.set_focus();
    op(0);
    // 之前开着网页面板的话，跟着一起回来（页面没重新加载）。
    // 之前开着网页区的话，跟着一起恢复（子 WebView 留在窗口里，不重新加载）。
    let mut sync_ms = 0u128;
    if WEB_PANEL_OPEN.load(Ordering::Relaxed) && web_enabled_at(window.app_handle()) {
        let before = started.elapsed();
        let handle = window.app_handle().clone();
        op(7);
        let _ = sync_web_side(&handle, true);
        op(0);
        sync_ms = started.elapsed().saturating_sub(before).as_millis();
    }
    // Windows 的前台锁会吞掉单纯的 show+focus，必须走 force_foreground，
    // 否则按完快捷键打不了字。
    // show() 只是排进事件循环，此刻窗口可能还没真正绘制出来；延迟一点再抢
    // 一次前台，比在同一帧里连调两次可靠。
    // 抢前台得在窗口自己的线程上做：跨线程 SetFocus 是同步的，主线程正走在键盘
    // 消息里时两边互相等，连续呼出几次就死锁。等待放工作线程，执行排回主线程。
    let handle = window.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(130));
        let task = handle.clone();
        let _ = handle.run_on_main_thread(move || {
            op(17);
            if let Ok(hwnd) = task.hwnd() {
                hexbench_core::sys::force_foreground(hwnd.0 as isize);
            }
            op(0);
        });
    });
    // 网页窗口跟着面板一起回来：页面还在里面，不会重新加载。
    // 内置网页被关掉时不能跟着弹：它是个 always_on_top 的窗口，会压在面板上。
    if web_enabled_at(window.app_handle()) {
        if let Some(site) = window.app_handle().get_webview_window(SITE_WEBVIEW) {
            op(8);
            place_site_window(window, &site);
            let _ = site.show();
            op(0);
        }
    }
    op(9);
    let _ = window.app_handle().emit("launcher-shown", ());
    op(0);
    log::info!(
        "launcher: shown (show={}ms web={web_ms}ms sync={sync_ms}ms total={}ms)",
        after_show.as_millis(),
        started.elapsed().as_millis()
    );
}

fn open_launcher(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("launcher") {
        reveal_launcher(&window, launcher_appearance(app));
        return;
    }
    // 关掉内嵌网页时面板窗口可能被一起带走，但 `launcher` 这个 label 还挂在
    // 旧 WebView 上：不先清掉，重建就会报「label already exists」，
    // 用户看到的就是「按热键没反应」。
    if let Some(stale) = app.get_webview("launcher") {
        log::warn!("launcher: clearing stale webview before rebuild");
        let _ = stale.close();
    }
    if let Some(leftover) = app.get_window("launcher") {
        log::warn!("launcher: destroying leftover window before rebuild");
        // 旧窗口的拖放登记要一起摘掉：句柄可能被新窗口复用，
        // 留着会让新面板的「已登记」判断误以为已经挂过。
        if let Ok(hwnd) = leftover.hwnd() {
            hexbench_core::drop_target::detach(hwnd.0 as isize);
        }
        let _ = leftover.destroy();
    }
    // Creating a WebView2 window re-enters the event loop: doing it on the UI
    // thread froze the whole app for five seconds. Build it on a worker, then
    // reveal it from there.
    let handle = app.clone();
    let appearance = launcher_appearance(app);
    thread::spawn(move || {
        // 销毁是异步的：等它落地再建，否则还会撞 label。
        thread::sleep(Duration::from_millis(120));
        if let Some(window) = build_launcher(&handle) {
            reveal_launcher(&window, appearance);
        }
    });
}

fn show_launcher(app: &AppHandle) {
    // 面板还没出来时，前台窗口才是「用户想输入的地方」；已经显示时别覆盖，
    // 否则选完文件夹重新 reveal 那一下会把目标记成面板自己。
    let already_visible = app
        .get_webview_window("launcher")
        .and_then(|window| panel_visible(&window))
        .unwrap_or(false);
    if !already_visible {
        capture_launcher_return();
    }
    open_launcher(app);
}

pub(super) fn hide_launcher(app: &AppHandle, reason: &str) {
    let started = Instant::now();
    log::info!(
        "launcher: hide ({reason}, site_open={})",
        app.get_webview_window(SITE_WEBVIEW).is_some()
    );
    if let Some(window) = app.get_webview_window("launcher") {
        // 已经藏起来了就不要再存一次尺寸、再写一遍配置：连续呼出呼入时
        // 这里会被失焦事件连续触发，重复写盘只是白白抖硬盘。
        let was_visible = panel_visible(&window).unwrap_or(false);
        if was_visible {
            op(10);
            store_panel_size(&window);
            op(0);
        }
        let after_store = started.elapsed().as_millis();
        op(11);
        let _ = window.hide();
        op(0);
        let after_hide = started.elapsed().as_millis();
        if panel_visible(&window) == Some(true) {
            log::warn!("launcher: hide() 没生效，直接纠正窗口显示状态");
            if let Ok(hwnd) = window.hwnd() {
                hexbench_core::sys::hide_window(hwnd.0 as isize);
            }
        }
        // 网页窗口是独立窗口：面板收起时一起隐藏
        if let Some(web) = web_window_handle() {
            // 收起前存一次：节流可能把最后一次拖动丢掉，这里以窗口实际状态为准
            op(12);
            store_current_web_geometry(&web);
            op(0);
            let after_web_store = started.elapsed().as_millis();
            op(13);
            let _ = web.hide();
            op(0);
            log::info!(
                "launcher: hide steps store={after_store}ms panel={after_hide}ms webstore={after_web_store}ms webhide={}ms",
                started.elapsed().as_millis()
            );
        }
    }
    // 网页面板跟着面板一起收起：页面继续跑，但不再挡在前台。
    // 用句柄隐藏：这个窗口会从注册表消失，查不到。
    // 网页是面板窗口里的子 WebView，跟着窗口一起隐藏，不用单独处理。
    op(15);
    let keep = app
        .state::<AppState>()
        .shared
        .lock()
        .unwrap()
        .config
        .launcher
        .site_keep_alive_secs;
    op(0);
    if keep == 0 {
        op(14);
        close_site_window(app);
        op(0);
        return;
    }
    let handle = app.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(keep as u64));
        let visible = handle
            .get_webview_window("launcher")
            .map(|window| panel_visible(&window).unwrap_or(false))
            .unwrap_or(false);
        if visible {
            return;
        }
        log::info!("launcher: page idle for too long, closing the site window");
        op(14);
        close_site_window(&handle);
        op(0);
    });
}

pub(super) fn toggle_launcher(app: &AppHandle) {
    let enabled = app
        .state::<AppState>()
        .shared
        .lock()
        .unwrap()
        .config
        .launcher
        .enabled;
    if !enabled {
        return;
    }
    // 用真实可见状态判断，不用 tao 那份可能过期的缓存。
    match app.get_webview_window("launcher") {
        Some(window) if panel_visible(&window).unwrap_or(false) => hide_launcher(app, "toggle"),
        _ => show_launcher(app),
    }
}
