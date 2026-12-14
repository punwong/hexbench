use super::*;

/// 独立网页窗口的标签。
pub(super) const SITE_WEBVIEW: &str = "site";

/// 网页窗口和面板之间的间距（逻辑像素）。
const SITE_GAP: f64 = 0.0;

/// Windows 给窗口留的不可见外框宽度（实测 8px）。
/// 网页面板要「贴住」面板而不是留缝，就得把这圈隐形边抵掉。
const WEB_FRAME_INSET: f64 = 8.0;

/// 窗口尺寸变化后，把网页子 WebView 重新铺到右栏。
///
/// 不能靠 auto_resize：issue #9611 明确说它会破坏固定横向位置；
/// issue #13318 给的官方临时解法就是自己监听 resize 再 set_size。
pub(super) fn reflow_web_page(app: &AppHandle) {
    let Some(window) = app.get_webview_window("launcher") else {
        return;
    };
    let Ok(size) = window.inner_size() else {
        return;
    };
    let scale = window.scale_factor().unwrap_or(1.0);
    let width = size.width as f64 / scale;
    let height = size.height as f64 / scale;
    if let Some(page) = app.get_webview(SITE_WEBVIEW) {
        let _ = page.set_position(tauri::LogicalPosition::new(
            (width - WEB_COLUMN_WIDTH).max(0.0),
            WEB_TOOLBAR,
        ));
        let _ = page.set_size(tauri::LogicalSize::new(
            WEB_COLUMN_WIDTH,
            (height - WEB_TOOLBAR).max(80.0),
        ));
    }
}

pub(super) fn sync_web_side(app: &AppHandle, open: bool) -> Result<(), String> {
    log::info!("web: sync_web_side open={open}");
    // 设置里关掉内置网页之后，任何路径都不该再建出网页窗口/子 WebView。
    if !web_enabled_at(app) {
        WEB_PANEL_OPEN.store(false, Ordering::Relaxed);
        return Ok(());
    }
    if open {
        ensure_web_window(app)?;
    }
    if let Some(web) = web_window_handle() {
        if open {
            place_web_window(app, &web);
            let _ = web.show();
        } else {
            op(16);
            let _ = web.hide();
            op(0);
        }
    }
    WEB_PANEL_OPEN.store(open, Ordering::Relaxed);
    Ok(())
}

#[tauri::command]
pub(super) fn web_panel_show(app: AppHandle) -> Result<bool, String> {
    sync_web_side(&app, true)?;
    Ok(true)
}

#[tauri::command]
pub(super) fn web_panel_hide(app: AppHandle) -> Result<bool, String> {
    sync_web_side(&app, false)?;
    Ok(false)
}

/// 建独立网页窗口（我们的 web.html：顶栏图标标签 + 下面挂子 WebView）。
pub(super) fn ensure_web_window(app: &AppHandle) -> Result<tauri::WebviewWindow, String> {
    if let Some(existing) = app.get_webview_window(WEB_PANEL) {
        return Ok(existing);
    }
    let (cursor_x, cursor_y) = hexbench_core::sys::cursor_position();
    let (_x, _y, _w, area_h) =
        hexbench_core::sys::work_area_at(cursor_x, cursor_y).unwrap_or((0, 0, 1920, 1080));
    // 工作区高度是物理像素，inner_size 要逻辑值。
    let area_h = area_h as f64 / scale_at_cursor(app);
    let height = (area_h * 0.85).max(320.0);
    let built = tauri::WebviewWindowBuilder::new(app, WEB_PANEL, tauri::WebviewUrl::App("web.html".into()))
        .title("网页")
        .additional_browser_args(WEBVIEW_ARGS)
        .inner_size(WEB_COLUMN_WIDTH, height)
        .decorations(false)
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
    let (cursor_x, cursor_y) = hexbench_core::sys::cursor_position();
    let (area_x, area_y, area_w, area_h) =
        hexbench_core::sys::work_area_at(cursor_x, cursor_y).unwrap_or((0, 0, 1920, 1080));
    // 工作区是物理像素；下面算出的宽高 / 位置都交给 LogicalSize / LogicalPosition，
    // 所以先按光标所在屏幕的缩放换成逻辑值。不换算的话 150% 下右边贴边放出来的
    // 网页窗口左边缘会落到屏幕外，整个窗口看不见。
    let scale = scale_at_cursor(app);
    let area_x = area_x as f64 / scale;
    let area_y = area_y as f64 / scale;
    let area_w = area_w as f64 / scale;
    let area_h = area_h as f64 / scale;
    let pct_width = (area_w * width_percent as f64 / 100.0).max(240.0);
    let pct_height = (area_h * height_percent as f64 / 100.0).max(240.0);

    // 优先级：跟随面板 > 记住的拖动结果 > 固定贴一侧
    let (width, height, left, top) = if follow {
        let (left, top) = match app.get_webview_window("launcher") {
            Some(panel) => {
                let scale = panel.scale_factor().unwrap_or(1.0);
                match (panel.outer_position(), panel.inner_size()) {
                    (Ok(position), Ok(size)) => (
                        (position.x as f64 / scale + size.width as f64 / scale + 8.0).round(),
                        (position.y as f64 / scale).round(),
                    ),
                    _ => (area_x, area_y),
                }
            }
            None => (area_x, area_y),
        };
        (pct_width, pct_height, left, top)
    } else if let Some((saved_x, saved_y, saved_w, saved_h)) = saved {
        // 用户拖过：位置和大小都按他拖出来的来
        (saved_w, saved_h, saved_x as f64, saved_y as f64)
    } else if side == "left" {
        (
            pct_width,
            pct_height,
            area_x,
            area_y + (area_h - pct_height) / 2.0,
        )
    } else {
        (
            pct_width,
            pct_height,
            area_x + area_w - pct_width,
            area_y + (area_h - pct_height) / 2.0,
        )
    };

    let _ = web.set_size(tauri::LogicalSize::new(width, height));
    let _ = web.set_position(tauri::LogicalPosition::new(left, top));
    reflow_site_page(app, width, height);
    log::info!("web: placed at {left},{top} {width}x{height} follow={follow}");
    store_web_geometry(
        app,
        left.round() as i32,
        top.round() as i32,
        width.round() as u32,
        height.round() as u32,
    );
}

/// 子 WebView 按窗口尺寸重新排版。
///
/// 它是按创建时的窗口尺寸摆的，窗口一旦改大小（程序改或用户拖边角），
/// 不重排就会留在旧位置/旧尺寸 —— 表现就是「网页内容空白」。
pub(super) fn reflow_site_page(app: &AppHandle, width: f64, height: f64) {
    if let Some(page) = app.get_webview(SITE_WEBVIEW) {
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
    let scale = window.scale_factor().unwrap_or(1.0);
    let (Ok(position), Ok(size)) = (window.outer_position(), window.inner_size()) else {
        return;
    };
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
    let (Ok(position), Ok(size)) = (window.outer_position(), window.inner_size()) else {
        return;
    };
    let x = (position.x as f64 / scale).round() as i32;
    let y = (position.y as f64 / scale).round() as i32;
    let w = (size.width as f64 / scale).round() as u32;
    let h = (size.height as f64 / scale).round() as u32;
    // 拖边角时子网页要跟着变，否则看起来像卡住了
    reflow_site_page(window.app_handle(), w as f64, h as f64);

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

    let handle = window.app_handle().clone();
    {
        let state = handle.state::<AppState>();
        let mut shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let launcher = &mut shared.config.launcher;
        launcher.site_x = x;
        launcher.site_y = y;
        launcher.site_w = w;
        launcher.site_h = h;
        launcher.site_pct_w = launcher.site_width_percent.clamp(10, 90);
        launcher.site_pct_h = launcher.site_height_percent.clamp(20, 100);
    }
    let state = handle.state::<AppState>();
    if let Err(error) = state.persist_current() {
        log::warn!("web: save geometry failed: {error}");
    } else {
        log::info!("web: geometry saved {w}x{h} at {x},{y}");
    }
}

/// 记下用户拖出来的面板尺寸（收起时调用最可靠）。
pub(super) fn store_panel_size(window: &tauri::WebviewWindow) {
    let scale = window.scale_factor().unwrap_or(1.0);
    let Ok(size) = window.inner_size() else {
        return;
    };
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
/// 不能用 `get_webview_window("web")` 去找：实测这个窗口的 webview 注册了、
/// 窗口实体却没进注册表（自测输出 `web missing` 就是这么来的）。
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
    // 现在的网页是挂在 `web` 窗口里的子 WebView，get_webview_window 找不到它；
    // 旧的独立窗口还留着兜底。
    if let Some(page) = app.get_webview(SITE_WEBVIEW) {
        let _ = page.close();
    }
    if let Some(window) = app.get_webview_window(SITE_WEBVIEW) {
        let _ = window.close();
    }
    if let Ok(mut last) = LAST_SITE_URL.lock() {
        *last = None;
    }
}

/// 把网页窗口摆到面板右侧、高度对齐面板。
pub(super) fn place_site_window(panel: &tauri::WebviewWindow, site: &tauri::WebviewWindow) {
    let scale = panel.scale_factor().unwrap_or(1.0);
    let (Ok(position), Ok(size)) = (panel.outer_position(), panel.inner_size()) else {
        return;
    };
    let left = (position.x as f64 / scale + size.width as f64 / scale + SITE_GAP - WEB_FRAME_INSET).round();
    let top = (position.y as f64 / scale).round();
    let height = (size.height as f64 / scale).max(240.0);
    let _ = site.set_position(tauri::LogicalPosition::new(left, top));
    let _ = site.set_size(tauri::LogicalSize::new(WEB_COLUMN_WIDTH, height));
}

/// 建一个独立的网页窗口（不是子 WebView）。
///
/// 独立窗口的好处：面板显示/隐藏/改尺寸都不会连累它，
/// 页面可以真的留在后台（AI 回答不断），也不会出现两边尺寸对不齐的错位。
fn build_site_window(app: &AppHandle, url: tauri::Url) -> Result<(), String> {
    let panel = app.get_webview_window("launcher").ok_or("面板还没建好")?;
    let scale = panel.scale_factor().unwrap_or(1.0);
    let (Ok(position), Ok(size)) = (panel.outer_position(), panel.inner_size()) else {
        return Err("拿不到面板位置".to_string());
    };
    let left = (position.x as f64 / scale + size.width as f64 / scale + SITE_GAP - WEB_FRAME_INSET).round();
    let top = (position.y as f64 / scale).round();
    let height = (size.height as f64 / scale).max(240.0);
    tauri::WebviewWindowBuilder::new(app, SITE_WEBVIEW, tauri::WebviewUrl::External(url))
        .title("网页")
        .additional_browser_args(WEBVIEW_ARGS)
        .inner_size(WEB_COLUMN_WIDTH, height)
        .position(left, top)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .user_agent(SITE_USER_AGENT)
        .on_page_load(|webview, payload| {
            if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
                let _ = webview.app_handle().emit("launcher-site-loaded", ());
            }
        })
        .build()
        .map_err(|error| format!("开不了网页窗口：{error}"))?;
    Ok(())
}

/// 面板是个小窗口，按 PC 版请求的话很多站点的自适应会挤成一条缝。
/// 统一用安卓 Chrome 的 UA，让站点直接给移动版布局。
const SITE_USER_AGENT: &str = "Mozilla/5.0 (Linux; Android 14; Pixel 8) \
AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Mobile Safari/537.36";

/// 在面板内容区里挂一个真正的 WebView 打开网址。
///
/// 用子 WebView 而不是 iframe：Google / ChatGPT 这类站点会发
/// `X-Frame-Options: DENY`，iframe 直接被拒；子 WebView 是一个独立浏览器，
/// 不受这条限制。
/// 面板当前是不是竖版网页模式。
///
/// 窗口可能被销毁重建（收起久了、或系统回收），前端状态会一起没；
/// 把这个记在这里，重建后仍然知道该用竖版尺寸。
pub(super) static LAUNCHER_WEB_MODE: AtomicBool = AtomicBool::new(false);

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
/// 侧边栏宽度，和 launcher.html 里的 .sidebar 保持一致。
/// 工具栏高度，和 launcher.html 里的 .toolbar 保持一致。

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
    if !web_enabled_at(&app) {
        return Err("内置网页已关闭，先到「设置 → 快捷面板 → 内置网页」打开".to_string());
    }
    let normalized = hexbench_core::net::normalize_url(&url);
    let parsed: tauri::Url = normalized
        .parse()
        .map_err(|_| "网址格式不对，需要以 http:// 或 https:// 开头".to_string())?;
    if let Some(existing) = app.get_webview_window(SITE_WEBVIEW) {
        let _ = existing.navigate(parsed);
        // 不在这里 show()：预建窗口该保持隐藏，否则一开机就自己弹出来。
        return Ok(());
    }
    build_site_window(&app, parsed)?;
    log::info!("launcher: opened site {url}");
    Ok(())
}

/// 独立网页面板的窗口标签。
pub(super) const WEB_PANEL: &str = "web";
/// 网页面板顶栏高度，必须和 web.html 里 `.bar` 的高度一致。
const WEB_TOOLBAR: f64 = 40.0;

/// 开关右侧网页栏：返回操作后的状态（true = 已打开）。
/// 前端只负责显示，加宽窗口和挂子 WebView 都在这里做完。
#[tauri::command]
pub(super) fn web_side_toggle(app: AppHandle) -> Result<bool, String> {
    let open = !WEB_PANEL_OPEN.load(Ordering::Relaxed);
    sync_web_side(&app, open)?;
    Ok(open)
}

/// 网页栏当前是否打开（前端每次呼出时问一次，避免前后端状态各走各的）。
#[tauri::command]
pub(super) fn web_side_state() -> bool {
    WEB_PANEL_OPEN.load(Ordering::Relaxed)
}

#[tauri::command]
pub(super) async fn web_page_open(app: AppHandle, url: String) -> Result<(), String> {
    if !web_enabled_at(&app) {
        return Err("内置网页已关闭，先到「设置 → 快捷面板 → 内置网页」打开".to_string());
    }
    let normalized = hexbench_core::net::normalize_url(&url);
    let parsed: tauri::Url = normalized
        .parse()
        .map_err(|_| "网址格式不对，需要以 http:// 或 https:// 开头".to_string())?;
    // add_child 定义在 Window 上：用持有句柄换出底层 Window，
    // get_window(WEB_PANEL) 查不到（这个窗口实体不在注册表里）。
    let web_panel = web_window_handle().ok_or_else(|| "网页面板还没建好".to_string())?;
    let window = web_panel.as_ref().window();
    if let Some(existing) = app.get_webview(SITE_WEBVIEW) {
        let same = LAST_SITE_URL
            .lock()
            .map(|last| last.as_deref() == Some(normalized.as_str()))
            .unwrap_or(false);
        if !same {
            let _ = existing.navigate(parsed);
            if let Ok(mut last) = LAST_SITE_URL.lock() {
                *last = Some(normalized);
            }
            log::info!("web: navigated to {url}");
        }
        // 不 show()：预建窗口要保持隐藏，否则一开机就自己弹出来。
        return Ok(());
    }
    let scale = window.scale_factor().unwrap_or(1.0);
    let size = window.inner_size().map_err(|error| error.to_string())?;
    let width = size.width as f64 / scale;
    let height = (size.height as f64 / scale - WEB_TOOLBAR).max(120.0);
    window
        .add_child(
            tauri::WebviewBuilder::new(SITE_WEBVIEW, tauri::WebviewUrl::External(parsed))
                .user_agent(SITE_USER_AGENT)
                .on_page_load(|webview, payload| {
                    if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
                        let _ = webview.app_handle().emit("launcher-site-loaded", ());
                    }
                }),
            // 左右各让 1px、底部让 1px：留给 CSS 画的发丝边框。
            tauri::LogicalPosition::new(1.0, WEB_TOOLBAR),
            tauri::LogicalSize::new((width - 2.0).max(80.0), (height - 1.0).max(80.0)),
        )
        .map_err(|error| format!("开不了网页：{error}"))?;
    if let Ok(mut last) = LAST_SITE_URL.lock() {
        *last = Some(normalized);
    }
    log::info!("web: opened {url}");
    Ok(())
}

#[tauri::command]
pub(super) fn web_page_nav(app: AppHandle, action: String) {
    let Some(webview) = app.get_webview(SITE_WEBVIEW) else {
        return;
    };
    let script = match action.as_str() {
        "back" => "history.back()",
        "forward" => "history.forward()",
        "reload" => "location.reload()",
        _ => return,
    };
    let _ = webview.eval(script);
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
pub(super) fn launcher_site_nav(app: AppHandle, action: String) {
    let script = match action.as_str() {
        "back" => "history.back()",
        "forward" => "history.forward()",
        "reload" => "location.reload()",
        _ => return,
    };
    if let Some(page) = app.get_webview(SITE_WEBVIEW) {
        let _ = page.eval(script);
        return;
    }
    if let Some(window) = app.get_webview_window(SITE_WEBVIEW) {
        let _ = window.eval(script);
    }
}

#[tauri::command]
pub(super) fn launcher_site_bounds(_app: AppHandle, _x: f64, _y: f64, _width: f64, _height: f64) {}
