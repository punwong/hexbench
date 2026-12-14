use super::web_layout::{Dock, Rect, arrange};
use super::*;

// Programmatic placement is not a manual resize. Keep the preferred width
// when a narrow display temporarily forces a smaller web window.
static LAST_WEB_RECT: Mutex<Option<Rect>> = Mutex::new(None);
static PLACING: AtomicBool = AtomicBool::new(false);
static FITTED_PANEL: Mutex<Option<PhysicalSize<u32>>> = Mutex::new(None);

// A native child can fail after Tauri has already registered its label. Use a
// fresh label on recreation and only confirm readiness from a page callback.
static NEXT_SITE: AtomicU64 = AtomicU64::new(1);
static ACTIVE_SITE: AtomicU64 = AtomicU64::new(0);
static LOADED_SITE: AtomicU64 = AtomicU64::new(0);
static OPENING: Mutex<()> = Mutex::new(());

fn site_view(app: &AppHandle) -> Option<tauri::Webview> {
    let id = ACTIVE_SITE.load(Ordering::Acquire);
    if id == 0 {
        return None;
    }
    app.get_webview(&format!("site-{id}"))
}

#[cfg(debug_assertions)]
pub(super) fn site_loaded() -> bool {
    let id = ACTIVE_SITE.load(Ordering::Acquire);
    id != 0 && id == LOADED_SITE.load(Ordering::Acquire)
}

pub(super) fn sync_web_side(app: &AppHandle, open: bool) -> Result<(), String> {
    log::info!("web: sync_web_side open={open}");
    let open = open && web_enabled_at(app);
    if open {
        let web = ensure_web_window(app)?;
        place_web_window(app, &web);
        web.show().map_err(|e| e.to_string())?;
        // The shell outlives its child when the keep-alive timer expires.
        if site_view(app).is_none() {
            let _ = web.eval("window.refreshSites?.()");
        }
    } else if let Some(web) = web_window_handle() {
        web.hide().map_err(|e| e.to_string())?;
    }
    WEB_PANEL_OPEN.store(open, Ordering::Relaxed);
    Ok(())
}

#[tauri::command(async)]
pub(super) fn web_panel_show(app: AppHandle) -> Result<bool, String> {
    sync_web_side(&app, true)?;
    Ok(web_side_state())
}

#[tauri::command]
pub(super) fn web_panel_hide(app: AppHandle) -> Result<bool, String> {
    sync_web_side(&app, false)?;
    Ok(false)
}

/// 建独立网页窗口（我们的 web.html：顶栏图标标签 + 下面挂子 WebView）。
pub(super) fn ensure_web_window(app: &AppHandle) -> Result<tauri::WebviewWindow, String> {
    static BUILDING: Mutex<()> = Mutex::new(());
    // A multi-webview window no longer satisfies get_webview_window().
    if let Some(existing) = web_window_handle() {
        return Ok(existing);
    }
    let _building = BUILDING.try_lock().map_err(|_| "网页窗口正在创建")?;
    if let Some(existing) = web_window_handle() {
        return Ok(existing);
    }
    if let Some(existing) = app.get_webview_window(WEB_PANEL) {
        *WEB_WINDOW.lock().unwrap_or_else(|e| e.into_inner()) = Some(existing.clone());
        return Ok(existing);
    }
    let (cursor_x, cursor_y) = hexbench_core::sys::cursor_position();
    let (_, top, _, bottom) =
        hexbench_core::sys::work_area_at(cursor_x, cursor_y).unwrap_or((0, 0, 1920, 1080));
    // 工作区高度是物理像素，inner_size 要逻辑值。
    let area_h = (bottom - top) as f64 / scale_at_cursor(app);
    let height = (area_h * 0.85).max(320.0);
    let built =
        tauri::WebviewWindowBuilder::new(app, WEB_PANEL, tauri::WebviewUrl::App("web.html".into()))
            .title("网页")
            .additional_browser_args(WEBVIEW_ARGS)
            .inner_size(WEB_COLUMN_WIDTH, height)
            .decorations(false)
            .shadow(false)
            .resizable(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .visible(false)
            .build()
            .map_err(|error| format!("开不了网页窗口：{error}"))?;
    // 存下句柄：这个窗口实体不会出现在 get_webview_window 的查找结果里
    if let Ok(mut held) = WEB_WINDOW.lock() {
        *held = Some(built.clone());
    }
    // 拖动 / 改大小：重排子网页并记住几何
    {
        let probe = built.clone();
        built.on_window_event(move |event| {
            if matches!(
                event,
                tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_)
            ) {
                remember_web_geometry(&probe);
            }
        });
    }
    Ok(built)
}

/// 摆网页窗口：默认固定贴屏幕一侧；勾了「跟随面板」才贴到面板右边。
pub(super) fn place_web_window(app: &AppHandle, web: &tauri::WebviewWindow) {
    let (width_percent, height_percent, follow, side, saved) = {
        let state = app.state::<AppState>();
        let shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let launcher = &shared.config.launcher;
        let pct_w = launcher.site_width_percent.clamp(10, 90);
        let pct_h = launcher.site_height_percent.clamp(20, 100);
        // 拖动保存的几何：关掉「记住位置」或改了百分比都不算数
        let saved = (launcher.site_remember_position
            && launcher.site_w > 0
            && launcher.site_h > 0
            && launcher.site_pct_w == pct_w
            && launcher.site_pct_h == pct_h)
            .then_some((
                launcher.site_x,
                launcher.site_y,
                launcher.site_w as f64,
                launcher.site_h as f64,
            ));
        (
            pct_w,
            pct_h,
            launcher.site_follow_panel,
            launcher.site_side.clone(),
            saved,
        )
    };
    let panel = app.get_webview_window("launcher");
    let panel_rect = panel.as_ref().and_then(|window| {
        let pos = window.outer_position().ok()?;
        let size = window.outer_size().ok()?;
        Some(Rect {
            x: pos.x,
            y: pos.y,
            w: size.width as i32,
            h: size.height as i32,
        })
    });
    let (x, y) = panel_rect
        .map(Rect::center)
        .unwrap_or_else(hexbench_core::sys::cursor_position);
    let panel_area = hexbench_core::sys::work_area_at(x, y).unwrap_or((0, 0, 1920, 1080));
    let mut edges = panel_area;
    let mut scale = app
        .monitor_from_point(x as f64, y as f64)
        .ok()
        .flatten()
        .map(|m| m.scale_factor())
        .unwrap_or(1.0);
    let dock = if follow {
        Dock::Follow
    } else if let Some((sx, sy, sw, sh)) = saved {
        // Preserve a window the user moved to another connected display.
        let cx = ((sx as f64 + sw / 2.0) * scale).round() as i32;
        let cy = ((sy as f64 + sh / 2.0) * scale).round() as i32;
        if hexbench_core::sys::point_on_monitor(cx, cy) {
            edges = hexbench_core::sys::work_area_at(cx, cy).unwrap_or(panel_area);
            if let Ok(Some(monitor)) = app.monitor_from_point(cx as f64, cy as f64) {
                scale = monitor.scale_factor();
            }
        }
        Dock::Remembered
    } else if side == "left" {
        Dock::Left
    } else {
        Dock::Right
    };
    let area = Rect::from_edges(edges);
    let pixels = |value: f64| (value * scale).round() as i32;
    // set_size takes the client size, set_position takes the outer origin.
    let frame = match (web.outer_size(), web.inner_size()) {
        (Ok(outer), Ok(inner)) => {
            let ratio = scale / web.scale_factor().unwrap_or(scale);
            let inset = |a: u32, b: u32| (a.saturating_sub(b) as f64 * ratio).round() as i32;
            (
                inset(outer.width, inner.width),
                inset(outer.height, inner.height),
            )
        }
        _ => (0, 0),
    };
    let mut requested = Rect {
        x: area.x,
        y: area.y,
        w: ((area.w as f64 * width_percent as f64 / 100.0).round() as i32).max(pixels(240.0)),
        h: ((area.h as f64 * height_percent as f64 / 100.0).round() as i32).max(pixels(240.0)),
    };
    if let Some((sx, sy, sw, sh)) = saved.filter(|_| dock == Dock::Remembered) {
        requested = Rect {
            x: pixels(sx as f64),
            y: pixels(sy as f64),
            w: pixels(sw),
            h: pixels(sh),
        };
    }
    requested.w = requested.w.saturating_add(frame.0);
    requested.h = requested.h.saturating_add(frame.1);
    let mut same_screen = panel_rect.filter(|_| edges == panel_area);
    // A manually enlarged panel may take up the entire work area after a
    // monitor change. Reserve a usable column while respecting its minimum.
    if let Some(p) = &mut same_screen {
        let limit = (area.w - pixels(248.0) - frame.0).max(pixels(520.0));
        p.w = p.w.min(limit);
        p.h = p.h.min(area.h.max(pixels(320.0)));
        p.x = p.x.clamp(area.x, (area.x + area.w - p.w).max(area.x));
        p.y = p.y.clamp(area.y, (area.y + area.h - p.h).max(area.y));
    }
    let (adjusted, target) = arrange(area, same_screen, requested, dock, pixels(8.0));
    if let (Some(window), Some(p), Some(original)) = (panel, adjusted, panel_rect) {
        if (p.w, p.h) != (original.w, original.h) {
            let size = PhysicalSize::new(p.w as u32, p.h as u32);
            let _ = window.set_size(size);
            *FITTED_PANEL.lock().unwrap_or_else(|e| e.into_inner()) = Some(size);
        }
        if p != original {
            let _ = window.set_position(PhysicalPosition::new(p.x, p.y));
        }
    }
    let width = (target.w - frame.0).max(1);
    let height = (target.h - frame.1).max(1);
    PLACING.store(true, Ordering::Release);
    let _ = web.set_position(PhysicalPosition::new(target.x, target.y));
    let _ = web.set_size(PhysicalSize::new(width as u32, height as u32));
    *LAST_WEB_RECT.lock().unwrap_or_else(|e| e.into_inner()) = Some(Rect {
        w: width,
        h: height,
        ..target
    });
    PLACING.store(false, Ordering::Release);
    reflow_site_page(app, width as f64 / scale, height as f64 / scale);
    log::info!(
        "web: placed outer={target:?} client={width}x{height} panel={adjusted:?} follow={follow}"
    );
}

/// 子 WebView 按窗口尺寸重新排版。
///
/// 它是按创建时的窗口尺寸摆的，窗口一旦改大小（程序改或用户拖边角），
/// 不重排就会留在旧位置/旧尺寸 —— 表现就是「网页内容空白」。
pub(super) fn reflow_site_page(app: &AppHandle, width: f64, height: f64) {
    if let Some(page) = site_view(app) {
        let _ = page.set_position(tauri::LogicalPosition::new(1.0, WEB_TOOLBAR));
        let _ = page.set_size(tauri::LogicalSize::new(
            (width - 2.0).max(80.0),
            (height - WEB_TOOLBAR - 1.0).max(80.0),
        ));
    }
}

/// 把网页窗口的几何写进配置（立即落盘，调用方负责防抖）。
pub(super) fn store_web_geometry(app: &AppHandle, x: i32, y: i32, w: u32, h: u32) {
    {
        let state = app.state::<AppState>();
        let mut shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let launcher = &mut shared.config.launcher;
        if !launcher.site_remember_position || launcher.site_follow_panel {
            return;
        }
        launcher.site_x = x;
        launcher.site_y = y;
        launcher.site_w = w;
        launcher.site_h = h;
        launcher.site_pct_w = launcher.site_width_percent.clamp(10, 90);
        launcher.site_pct_h = launcher.site_height_percent.clamp(20, 100);
    }
    let state = app.state::<AppState>();
    if let Err(error) = state.persist_current() {
        log::warn!("web: save geometry failed: {error}");
    } else {
        log::info!("web: geometry saved {w}x{h} at {x},{y}");
    }
}

/// 按窗口当前实际位置和大小写一次配置（收起/摆放后调用最可靠）。
pub(super) fn store_current_web_geometry(window: &tauri::WebviewWindow) {
    if PLACING.load(Ordering::Acquire) || !window.is_visible().unwrap_or(false) {
        return;
    }
    let scale = window.scale_factor().unwrap_or(1.0);
    let (Ok(position), Ok(size)) = (window.outer_position(), window.inner_size()) else {
        return;
    };
    let current = Rect {
        x: position.x,
        y: position.y,
        w: size.width as i32,
        h: size.height as i32,
    };
    if LAST_WEB_RECT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(current)
        == Some(current)
    {
        return;
    }
    store_web_geometry(
        window.app_handle(),
        (position.x as f64 / scale).round() as i32,
        (position.y as f64 / scale).round() as i32,
        (size.width as f64 / scale).round() as u32,
        (size.height as f64 / scale).round() as u32,
    );
}
/// 用户拖动网页窗口（移动或拖边角改大小）后：重排子网页 + 记住几何。
fn remember_web_geometry(window: &tauri::WebviewWindow) {
    // 隐藏/显示过程中系统会上报一个临时位置（比如 130,130），
    // 那不是用户拖动，存下来会让下次呼出跑到奇怪的地方。
    if !window.is_visible().unwrap_or(false) {
        return;
    }
    let scale = window.scale_factor().unwrap_or(1.0);
    let Ok(size) = window.inner_size() else {
        return;
    };
    reflow_site_page(
        window.app_handle(),
        size.width as f64 / scale,
        size.height as f64 / scale,
    );
    if PLACING.load(Ordering::Acquire) {
        return;
    }

    // 拖动过程会持续触发，落盘做 800ms 防抖
    static LAST_SAVE: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|delta| delta.as_millis() as u64)
        .unwrap_or(0);
    if now.saturating_sub(LAST_SAVE.load(Ordering::Relaxed)) < 800 {
        return;
    }
    LAST_SAVE.store(now, Ordering::Relaxed);

    store_current_web_geometry(window);
}

/// 记下用户拖出来的面板尺寸（收起时调用最可靠）。
pub(super) fn store_panel_size(window: &tauri::WebviewWindow) {
    let scale = window.scale_factor().unwrap_or(1.0);
    let Ok(size) = window.inner_size() else {
        return;
    };
    if FITTED_PANEL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        == Some(size)
    {
        return;
    }
    let width = (size.width as f64 / scale).round() as u32;
    let height = (size.height as f64 / scale).round() as u32;
    if width < 240 || height < 160 {
        return;
    }
    let app = window.app_handle();
    {
        let state = app.state::<AppState>();
        let mut shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let launcher = &mut shared.config.launcher;
        launcher.panel_w = width;
        launcher.panel_h = height;
        launcher.panel_pct_w = launcher.width_percent.clamp(10, 100);
        launcher.panel_pct_h = launcher.height_percent.clamp(10, 100);
    }
    let state = app.state::<AppState>();
    if let Err(error) = state.persist_current() {
        log::warn!("launcher: save size failed: {error}");
    } else {
        log::info!("launcher: size saved {width}x{height}");
    }
}
/// 网页窗口的句柄。
///
/// 加入子视图后多视图窗口不能再通过 get_webview_window 取回。
static WEB_WINDOW: Mutex<Option<tauri::WebviewWindow>> = Mutex::new(None);

/// 取网页窗口句柄。
pub(super) fn web_window_handle() -> Option<tauri::WebviewWindow> {
    WEB_WINDOW.lock().ok().and_then(|held| held.clone())
}

/// 设置里的「内置网页」是不是开着（默认开）。
pub(super) fn web_enabled_at(app: &AppHandle) -> bool {
    app.try_state::<AppState>()
        .and_then(|state| {
            state
                .shared
                .lock()
                .ok()
                .map(|shared| shared.config.launcher.web_enabled)
        })
        .unwrap_or(false)
}

/// 网页面板当前是不是「打开着」（用户点了 ✕ 才算关）。
/// 面板收起时网页跟着藏，但状态保留——下次呼出面板它一起回来。
pub(super) static WEB_PANEL_OPEN: AtomicBool = AtomicBool::new(false);

/// 网页当前打开的地址：地址没变就不重新导航（保住滚动位置和未完成的回答）。
static LAST_SITE_URL: Mutex<Option<String>> = Mutex::new(None);

pub(super) fn close_site_window(app: &AppHandle) {
    let id = ACTIVE_SITE.swap(0, Ordering::AcqRel);
    if id != 0 {
        if let Some(page) = app.get_webview(&format!("site-{id}")) {
            let _ = page.close();
        }
    }
    if let Ok(mut last) = LAST_SITE_URL.lock() {
        *last = None;
    }
}

/// 面板是个小窗口，按 PC 版请求的话很多站点的自适应会挤成一条缝。
/// 统一用安卓 Chrome 的 UA，让站点直接给移动版布局。
const SITE_USER_AGENT: &str = "Mozilla/5.0 (Linux; Android 14; Pixel 8) \
AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Mobile Safari/537.36";

/// 网页模式下内容区的矩形（逻辑像素，相对窗口客户区）。
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WebRect {
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) width: f64,
    pub(super) height: f64,
}

/// 网页列宽：接近手机竖屏的 390–430，移动版布局才会按设计稿呈现。
const WEB_COLUMN_WIDTH: f64 = 420.0;

#[tauri::command]
pub(super) fn launcher_set_web_mode(on: bool) -> Result<WebRect, String> {
    // 网页已经改成独立窗口，面板自己不再改尺寸；命令保留是为了兼容前端旧调用。
    let _ = on;
    Ok(WebRect {
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 0.0,
    })
}
#[tauri::command]
pub(super) async fn launcher_open_site(app: AppHandle, url: String) -> Result<(), String> {
    web_page_open(app, url).await
}

/// 独立网页面板的窗口标签。
pub(super) const WEB_PANEL: &str = "web";
/// 网页面板顶栏高度，必须和 web.html 里 `.bar` 的高度一致。
const WEB_TOOLBAR: f64 = 40.0;

/// 开关右侧网页栏：返回操作后的状态（true = 已打开）。
/// 前端只负责显示，加宽窗口和挂子 WebView 都在这里做完。
#[tauri::command(async)]
pub(super) fn web_side_toggle(app: AppHandle) -> Result<bool, String> {
    let open = !WEB_PANEL_OPEN.load(Ordering::Relaxed);
    sync_web_side(&app, open)?;
    Ok(web_side_state())
}

/// 网页栏当前是否打开（前端每次呼出时问一次，避免前后端状态各走各的）。
#[tauri::command]
pub(super) fn web_side_state() -> bool {
    WEB_PANEL_OPEN.load(Ordering::Relaxed)
}

#[tauri::command]
pub(super) async fn web_page_open(app: AppHandle, url: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || open_site(&app, url))
        .await
        .map_err(|e| e.to_string())?
}

fn open_site(app: &AppHandle, url: String) -> Result<(), String> {
    // Never wait on the UI thread. Only the short-lived worker owns this gate.
    let _opening = OPENING.try_lock().map_err(|_| "正在打开网页，请稍后重试")?;
    if !web_enabled_at(app) {
        return Err("内置网页已关闭".into());
    }
    let normalized = hexbench_core::net::normalize_url(&url);
    let parsed: tauri::Url = normalized.parse().map_err(|_| "网址格式不对")?;
    if !matches!(parsed.scheme(), "http" | "https") || !parsed.has_host() {
        return Err("只支持 HTTP 或 HTTPS 网址".into());
    }
    let web_panel = web_window_handle()
        .or_else(|| app.get_webview_window(WEB_PANEL))
        .ok_or("网页面板还没建好")?;
    if let Some(existing) = site_view(app) {
        let same = LAST_SITE_URL
            .lock()
            .is_ok_and(|last| last.as_ref() == Some(&normalized));
        if !same {
            existing
                .navigate(parsed)
                .map_err(|e| format!("网页导航失败：{e}"))?;
            *LAST_SITE_URL.lock().unwrap_or_else(|e| e.into_inner()) = Some(normalized);
        }
        return Ok(());
    }
    let window = web_panel.as_ref().window();
    let scale = window.scale_factor().unwrap_or(1.0);
    let size = window.inner_size().map_err(|error| error.to_string())?;
    let width = size.width as f64 / scale;
    let height = size.height as f64 / scale;
    let id = NEXT_SITE.fetch_add(1, Ordering::Relaxed);
    log::info!("web: creating site-{id}");
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    ACTIVE_SITE.store(id, Ordering::Release);
    let result = window.add_child(
        tauri::WebviewBuilder::new(format!("site-{id}"), tauri::WebviewUrl::External(parsed))
            // All views sharing WebView2's browser process must agree on the
            // environment options, otherwise creation can fail with 0x8007139F.
            .additional_browser_args(WEBVIEW_ARGS)
            .user_agent(SITE_USER_AGENT)
            .on_page_load(move |view, payload| {
                if ACTIVE_SITE.load(Ordering::Acquire) != id || payload.url().scheme() == "about" {
                    return;
                }
                let _ = tx.try_send(());
                if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
                    LOADED_SITE.store(id, Ordering::Release);
                    log::info!("web: page load finished site-{id}");
                    let _ = view.app_handle().emit("launcher-site-loaded", ());
                }
            }),
        tauri::LogicalPosition::new(1.0, WEB_TOOLBAR),
        tauri::LogicalSize::new(
            (width - 2.0).max(80.0),
            (height - WEB_TOOLBAR - 1.0).max(80.0),
        ),
    );
    let page = match result {
        Ok(page) => page,
        Err(error) => {
            let _ = ACTIVE_SITE.compare_exchange(id, 0, Ordering::AcqRel, Ordering::Acquire);
            log::error!("web: site-{id} creation failed: {error}");
            return Err(format!("网页视图创建失败：{error}"));
        }
    };
    // Only wait for the first navigation event, not for network completion.
    let started = rx.recv_timeout(Duration::from_secs(10)).is_ok() && web_enabled_at(app);
    if !started || ACTIVE_SITE.load(Ordering::Acquire) != id {
        let _ = ACTIVE_SITE.compare_exchange(id, 0, Ordering::AcqRel, Ordering::Acquire);
        let _ = page.close();
        log::warn!("web: site-{id} did not confirm navigation or was closed");
        return Err("网页视图未响应，请点击刷新重试".into());
    }
    *LAST_SITE_URL.lock().unwrap_or_else(|e| e.into_inner()) = Some(normalized);
    Ok(())
}

#[tauri::command]
pub(super) fn web_page_nav(app: AppHandle, action: String) -> Result<(), String> {
    let view = site_view(&app).ok_or("网页还未打开")?;
    match action.as_str() {
        "back" => view.eval("history.back()"),
        "forward" => view.eval("history.forward()"),
        "reload" => view.reload(),
        _ => return Err("未知的网页操作".into()),
    }
    .map_err(|e| e.to_string())
}

/// 网页面板标签页用的数据。
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WebSiteDto {
    pub(super) name: String,
    pub(super) url: String,
}

#[tauri::command]
pub(super) fn launcher_web_sites(app: AppHandle) -> Vec<WebSiteDto> {
    log::info!("web: launcher_web_sites called");
    let state = app.state::<AppState>();
    let shared = state
        .shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    shared
        .config
        .launcher
        .sites
        .iter()
        .map(|site| WebSiteDto {
            name: site.name.clone(),
            url: site.url.clone(),
        })
        .collect()
}
/// 抓站点标题，给设置页自动填名字用。
#[tauri::command]
pub(super) async fn site_title(url: String) -> String {
    tauri::async_runtime::spawn_blocking(move || hexbench_core::net::site_title(&url))
        .await
        .unwrap_or_default()
}

/// 站点图标，给顶部标签页用。
#[tauri::command]
pub(super) async fn site_icon(url: String) -> String {
    tauri::async_runtime::spawn_blocking(move || hexbench_core::net::favicon_data_uri(&url))
        .await
        .unwrap_or_default()
}

/// 关掉网页窗口。
#[tauri::command]
pub(super) fn launcher_close_site(app: AppHandle) {
    close_site_window(&app);
}

#[tauri::command]
pub(super) fn launcher_site_nav(app: AppHandle, action: String) -> Result<(), String> {
    web_page_nav(app, action)
}

#[tauri::command]
pub(super) fn launcher_site_bounds(_app: AppHandle, _x: f64, _y: f64, _width: f64, _height: f64) {}
