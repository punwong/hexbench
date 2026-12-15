use super::*;

/// 设置窗口每显示一次就加一。关窗后延迟回收的线程拿它判断这中间是不是又打开过，
/// 免得恰好在回收那一刻打开的窗口被销毁掉。
pub(super) static MAIN_SHOW_GEN: AtomicU64 = AtomicU64::new(0);

// Only the current opening may show a hidden window. A delayed dev response,
// hot reload or watchdog from an older window must not undo an explicit close.
static PENDING_SHOW: AtomicU64 = AtomicU64::new(0);

pub(super) fn cancel_pending_show() {
    PENDING_SHOW.store(0, Ordering::SeqCst);
}

/// A plain cargo build requests all WebViews from Vite. Wait before opening
/// any windows, including the launcher and restored notes. Bundled apps skip it.
pub(super) fn wait_for_dev_server(url: Option<&tauri::Url>) -> Result<(), String> {
    use std::net::IpAddr;
    if !tauri::is_dev() || std::env::args().any(|arg| arg == "--quit") {
        return Ok(());
    }
    let Some(url) = url.filter(|url| {
        url.scheme() == "http"
            && url
                .host_str()
                .and_then(|host| host.parse::<IpAddr>().ok())
                .is_some_and(|ip| ip.is_loopback())
    }) else {
        return Ok(());
    };
    let entry = url.join("src/main.tsx").map_err(|e| e.to_string())?;
    eprintln!("main: waiting for Vite module {entry}");
    let started = Instant::now();
    let budget = Duration::from_secs(150);
    while let Some(remaining) = budget.checked_sub(started.elapsed()) {
        if hexbench_core::net::dev_module_ready(entry.as_str(), remaining) {
            eprintln!(
                "main: Vite module ready after {}ms",
                started.elapsed().as_millis()
            );
            return Ok(());
        }
        thread::sleep(Duration::from_millis(400));
    }
    Err(format!(
        "main: Vite module timed out after 150s ({entry}). Check pnpm dev and restart HexBench."
    ))
}

/// The settings component calls take_pending_page in its mount effect. A browser
/// error document also sends PageLoad::Finished, but cannot send that IPC call.
pub(super) fn frontend_mounted(window: &tauri::WebviewWindow) {
    if tauri::is_dev() && window.label() == "main" {
        let generation = PENDING_SHOW.load(Ordering::SeqCst);
        if generation != 0 {
            schedule_main_show(window, generation, "React mounted");
        }
    }
}

/// 「显示 / 创建主窗口」和「关窗后延迟回收」共用的锁。
///
/// 关窗 5 秒后有个线程会销毁拿着「藏起来」状态的窗口。用户恰好在回收那一刻
/// 点「打开主界面」时，两条线程会撞在一起：`show()` 刚排进事件循环，回收线程
/// 紧接着把窗口销毁，界面上什么都不会出现，只能退出重开。这把锁把两件事排开。
static MAIN_LIFECYCLE: Mutex<()> = Mutex::new(());

pub(super) fn lock_main_lifecycle() -> std::sync::MutexGuard<'static, ()> {
    MAIN_LIFECYCLE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 窗口状态插件记哪些东西。位置和尺寸要，可见性不要：窗口什么时候出现由界面
/// 自己决定（见 `show_main_window_ready`），插件提前 `show()` 会把还没画的
/// 白色空窗口端出来。
pub(super) fn window_state_flags() -> tauri_plugin_window_state::StateFlags {
    tauri_plugin_window_state::StateFlags::all()
        & !tauri_plugin_window_state::StateFlags::DECORATIONS
        & !tauri_plugin_window_state::StateFlags::VISIBLE
}

/// 主窗口的页面画好了：套上上次的尺寸和位置，再显示出来。
///
/// 窗口是先藏着建的（见 `open_main_now`）。直接让它出现的话，用户会先看到一个
/// 纯白的空窗口，尺寸还是按屏幕算出来的默认值，随后窗口状态插件才把上次的尺寸
/// 和位置套上去——白框不但空，还会跳一下。
///
/// 这里**不**拿 `MAIN_LIFECYCLE`：它在主线程上跑，而回收线程是拿着那把锁等主线程
/// 办完销毁的。刚建出来的窗口也还没有对应的回收线程（没被关过），用不着防。
fn show_main_window_ready(window: &tauri::WebviewWindow, reason: &str) {
    use tauri_plugin_window_state::WindowExt;

    // 页面加载和显示之间隔着几十毫秒，这中间窗口可能已经被回收掉了。
    let Ok(hwnd) = window.hwnd() else { return };
    if window.is_visible().unwrap_or(false) {
        return;
    }
    // 页面加载和插件恢复状态是两条线，谁先到不一定；这里自己再套一次，
    // 保证窗口出现时就已经是上次的位置和大小。
    if let Err(error) = window.restore_state(window_state_flags()) {
        log::warn!("main: restore window state failed: {error}");
    }
    taskbar::set_window_icons(hwnd.0);
    let _ = window.show();
    if let Err(error) = window.set_focus() {
        log::warn!("main: set_focus failed: {error}");
    }
    log::info!("main: shown ({reason})");
}

/// 过 `delay` 之后在主线程上显示主窗口。
///
/// 恢复窗口状态、`show()` 都在主线程做：窗口状态插件自己也是在主线程上恢复的，
/// 跨线程同时调会互相等。延时是留给 React 提交第一帧的。
fn schedule_main_show(window: &tauri::WebviewWindow, generation: u64, reason: &'static str) {
    let window = window.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(40));
        let handle = window.app_handle().clone();
        let _ = handle.run_on_main_thread(move || {
            if PENDING_SHOW
                .compare_exchange(generation, 0, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                show_main_window_ready(&window, reason);
            }
        });
    });
}

fn watch_settings_load(window: tauri::WebviewWindow, generation: u64) {
    thread::spawn(move || {
        if tauri::is_dev() {
            // Dependencies may still be transforming. Never navigate away from
            // an in-flight module graph or expose a WebView2 error document.
            for _ in 0..120 {
                thread::sleep(Duration::from_secs(1));
                if PENDING_SHOW.load(Ordering::SeqCst) != generation {
                    return;
                }
            }
            use tauri_plugin_dialog::DialogExt;
            log::error!("main: Vite entry loaded but React did not mount within 120s");
            window
                .app_handle()
                .dialog()
                .message(
                    "设置页已等待两分钟。请检查 Vite 控制台是否有模块加载错误。页面加载完成后会自动显示。",
                )
                .title("HexBench 开发模式")
                .show(|_| {});
            return;
        }
        thread::sleep(Duration::from_millis(2500));
        if PENDING_SHOW.load(Ordering::SeqCst) == generation {
            log::warn!("main: settings page readiness timed out");
            schedule_main_show(&window, generation, "fallback");
        }
    });
}

/// 把主窗口叫到眼前，并把这次尝试的前因后果记进日志。
///
/// 只调 `show()` 不够：窗口如果停在**别的虚拟桌面**上，`show()` 只会让它在那块
/// 桌面上可见，用户眼前的桌面什么都不会发生——同样是「点了没反应」。
pub(super) fn show_main_window(reason: &str, window: &tauri::WebviewWindow) {
    let visible = window.is_visible().unwrap_or(false);
    let minimized = window.is_minimized().unwrap_or(false);
    let hwnd = window.hwnd().ok().map(|handle| handle.0 as isize).unwrap_or(0);
    let on_current = hexbench_core::sys::window_on_current_desktop(hwnd);
    log::info!(
        "main: open requested ({reason}) visible={visible} minimized={minimized} on_current_desktop={on_current:?}"
    );
    if on_current == Some(false) {
        match hexbench_core::sys::move_window_to_current_desktop(hwnd) {
            Ok(()) => log::info!("main: moved to the current virtual desktop"),
            Err(error) => log::warn!("main: move to current desktop failed: {error}"),
        }
    }
    if minimized {
        let _ = window.unminimize();
    }
    let _ = window.show();
    if let Err(error) = window.set_focus() {
        log::warn!("main: set_focus failed: {error}");
    }
    if window.is_visible().unwrap_or(false) {
        log::info!("main: shown");
        return;
    }
    // 刚创建 / 刚从别的桌面搬回来的窗口偶尔晚一拍才真正显示。
    log::warn!("main: still hidden after show, retrying");
    let retry = window.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(180));
        let _ = retry.show();
        let _ = retry.set_focus();
        log::info!(
            "main: retry done visible={:?} on_current_desktop={:?}",
            retry.is_visible(),
            retry
                .hwnd()
                .ok()
                .map(|handle| hexbench_core::sys::window_on_current_desktop(handle.0 as isize))
        );
    });
}

pub(super) fn open_main_now(app: &AppHandle) {
    check_update_if_stale(app);
    let _lifecycle = lock_main_lifecycle();
    if let Some(window) = app.get_webview_window("main") {
        if tauri::is_dev() && PENDING_SHOW.load(Ordering::SeqCst) != 0 {
            return;
        }
        MAIN_SHOW_GEN.fetch_add(1, Ordering::SeqCst);
        show_main_window("reuse", &window);
        return;
    }

    // 设置窗口宽度占工作区六成，高度给到七成二：设置页多是长表单，
    // 高度太省会把标签栏和预览都挤到折叠线以下。下限抬到 600，
    // 保证 125%/150% 缩放下也能露出一屏有效内容。
    // 工作区是物理像素，窗口尺寸要逻辑值，先按这块屏的缩放换算。
    let (cursor_x, cursor_y) = hexbench_core::sys::cursor_position();
    let scale = scale_at_cursor(app);
    let (width, height) = match hexbench_core::sys::work_area_at(cursor_x, cursor_y) {
        Some((left, top, right, bottom)) => (
            (((right - left) * 60 / 100) as f64 / scale).max(840.0),
            (((bottom - top) * 72 / 100) as f64 / scale).max(600.0),
        ),
        None => (980.0, 660.0),
    };
    log::info!("main: creating window ({width}x{height} logical)");
    let generation = MAIN_SHOW_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    PENDING_SHOW.store(generation, Ordering::SeqCst);
    match WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        // 任务栏和 Alt+Tab 里显示的名字：跟面板、格子区分开。
        .title("HexBench 设置")
        .additional_browser_args(WEBVIEW_ARGS)
        .inner_size(width, height)
        .min_inner_size(840.0, 600.0)
        // The app draws its own title bar and window buttons.
        .decorations(false)
        .zoom_hotkeys_enabled(false)
        .center()
        // 先藏着：页面画好再显示（见 `show_main_window_ready`）。让窗口先出现的话，
        // 用户先看到的是一个按屏幕算出来的、纯白的空框，随后才被上次的尺寸覆盖。
        .visible(false)
        .on_page_load(move |window, payload| {
            if !tauri::is_dev() && payload.event() == tauri::webview::PageLoadEvent::Finished {
                schedule_main_show(&window, generation, "page load");
            }
        })
        .build()
    {
        Ok(window) => watch_settings_load(window, generation),
        Err(error) => {
            cancel_pending_show();
            // 打不开设置窗口时不能只写日志：从托盘 / 热键点进来的用户会以为什么都没发生。
            log::error!("main window: build failed: {error}");
            use tauri_plugin_dialog::DialogExt;
            app.dialog()
                .message(format!("打不开设置窗口：{error}"))
                .title("HexBench")
                .show(|_| {});
        }
    }
}
