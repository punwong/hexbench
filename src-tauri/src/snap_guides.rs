use super::desktop::desktop_snapshot;
use super::native_fences::NATIVE_FENCES;
use super::*;

// ---------------------------------------------------------------- 吸附参考线（跨屏虚线）

/// 每个格子都是独立窗口，自己画不出边界以外的线。要像设计工具那样让虚线横跨整块
/// 桌面、连到被对齐的那一格，就得有一块「谁都能画」的画布：一块盖住虚拟屏幕的透明
/// 窗口，点击穿透、置顶、不进任务栏。启动时先建好藏起来（拖动期间显示、松手藏回去）——
/// 运行中再建窗口只会得到「有外壳、没 webview」的空窗，页面根本不会加载。
pub(super) const GUIDES_LABEL: &str = "snap-guides";

struct GuidesState {
    window: Option<tauri::WebviewWindow>,
    visible: bool,
    /// 建窗口失败过：同一次拖动里别再每帧都试，等下一次拖动再给一次机会。
    failed: bool,
    origin: (i32, i32),
    scale: f64,
    /// 上一次发出去的是哪组线。
    last: Option<[Option<hexbench_core::snap::Guide>; 2]>,
    last_emit: Instant,
}

fn guides_state() -> &'static Mutex<GuidesState> {
    static GUIDES: std::sync::OnceLock<Mutex<GuidesState>> = std::sync::OnceLock::new();
    GUIDES.get_or_init(|| {
        Mutex::new(GuidesState {
            window: None,
            visible: false,
            failed: false,
            origin: (0, 0),
            scale: 1.0,
            last: None,
            last_emit: Instant::now(),
        })
    })
}

/// 虚拟屏幕的物理范围（副屏在主屏左边 / 上边时坐标是负的）。
fn guides_bounds(app: &AppHandle) -> Option<(i32, i32, u32, u32)> {
    let state = app.state::<AppState>();
    let shared = state
        .shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let monitors = &shared.monitors;
    let left = monitors.iter().map(|m| m.x).min()?;
    let top = monitors.iter().map(|m| m.y).min()?;
    let right = monitors.iter().map(|m| m.x + m.w).max()?;
    let bottom = monitors.iter().map(|m| m.y + m.h).max()?;
    Some((
        left,
        top,
        (right - left).max(1) as u32,
        (bottom - top).max(1) as u32,
    ))
}

/// 建画布窗口本身（不显示）。只在启动阶段调用。
fn build_guides_window(app: &AppHandle, bounds: (i32, i32, u32, u32)) -> Option<tauri::WebviewWindow> {
    let (x, y, width, height) = bounds;
    let window =
        match WebviewWindowBuilder::new(app, GUIDES_LABEL, WebviewUrl::App("snap-guides.html".into()))
            .title("HexBench")
            .additional_browser_args(WEBVIEW_ARGS)
            .decorations(false)
            .zoom_hotkeys_enabled(false)
            .transparent(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .shadow(false)
            .resizable(false)
            .focused(false)
            .visible(false)
            .build()
        {
            Ok(window) => window,
            Err(error) => {
                log::warn!("snap-guides: build failed: {error}");
                return None;
            }
        };
    let _ = window.set_position(PhysicalPosition::new(x, y));
    let _ = window.set_size(PhysicalSize::new(width, height));
    let _ = window.set_ignore_cursor_events(true);
    // 拖动过程中弹出来的置顶窗口绝不能抢焦点，否则鼠标还按着、拖拽就被它打断了。
    if let Ok(hwnd) = window.hwnd() {
        hexbench_core::sys::set_no_activate(hwnd.0 as isize, true);
    }
    log::info!("snap-guides: canvas pre-built at {x},{y} {width}x{height}");
    Some(window)
}

/// 启动时把画布建好藏着。运行中新建的窗口没有 webview，页面加载不了。
pub(super) fn prebuild_guides(app: &AppHandle) {
    let Some(bounds) = guides_bounds(app) else {
        return;
    };
    let mut state = guides_state().lock().unwrap();
    if state.window.is_some() || app.get_webview_window(GUIDES_LABEL).is_some() {
        return;
    }
    if let Some(window) = build_guides_window(app, bounds) {
        let _ = window.hide();
        state.window = Some(window);
        state.visible = false;
    } else {
        state.failed = true;
    }
}

fn guides_window(app: &AppHandle, state: &mut GuidesState) -> Option<tauri::WebviewWindow> {
    let (x, y, width, height) = guides_bounds(app)?;
    let window = match state
        .window
        .clone()
        .or_else(|| app.get_webview_window(GUIDES_LABEL))
    {
        Some(window) => window,
        None => match build_guides_window(app, (x, y, width, height)) {
            Some(window) => window,
            None => {
                state.failed = true;
                return None;
            }
        },
    };
    let _ = window.set_position(PhysicalPosition::new(x, y));
    let _ = window.set_size(PhysicalSize::new(width, height));
    let _ = window.set_ignore_cursor_events(true);
    if let Ok(hwnd) = window.hwnd() {
        hexbench_core::sys::set_no_activate(hwnd.0 as isize, true);
    }
    state.window = Some(window.clone());
    state.origin = (x, y);
    state.scale = window.scale_factor().unwrap_or(1.0);
    if !state.visible {
        if let Err(error) = window.show() {
            log::warn!("snap-guides: show failed: {error}");
            state.failed = true;
            return None;
        }
        state.visible = true;
        log::info!("snap-guides: shown at {x},{y} {width}x{height}");
    }
    Some(window)
}

/// 换算成那块画布里的 CSS 坐标（画布原点是虚拟屏幕左上角，按窗口缩放除一次）。
fn guides_payload(state: &GuidesState, guides: [Option<hexbench_core::snap::Guide>; 2]) -> serde_json::Value {
    let (origin_x, origin_y) = state.origin;
    let scale = if state.scale > 0.0 { state.scale } else { 1.0 };
    let css = |value: i32| value as f64 / scale;
    let vertical = guides[0].map(|guide| {
        serde_json::json!({
            "x": css(guide.at - origin_x),
            "from": css(guide.from - origin_y),
            "to": css(guide.to - origin_y),
        })
    });
    let horizontal = guides[1].map(|guide| {
        serde_json::json!({
            "y": css(guide.at - origin_y),
            "from": css(guide.from - origin_x),
            "to": css(guide.to - origin_x),
        })
    });
    serde_json::json!({ "v": vertical, "h": horizontal })
}

/// 拖动 / 缩放过程中调用：有参考线就把线交给那层透明窗口去画。
pub(super) fn guides_update(app: &AppHandle, guides: [Option<hexbench_core::snap::Guide>; 2]) {
    let mut state = guides_state().lock().unwrap();
    if state.failed {
        return;
    }
    let empty = guides.iter().all(Option::is_none);
    // 没有线、画布也收着：没什么要画的。
    if empty && !state.visible {
        state.last = Some(guides);
        return;
    }
    // 变了立刻发；没变每 250ms 也补发一次。画布是第一次吸附时才建窗的，
    // 页面挂载前发出的那次事件会丢，靠这个心跳把当前这根线补过去。
    let changed = state.last != Some(guides);
    let due = state.last_emit.elapsed() >= Duration::from_millis(250);
    if !changed && !due {
        return;
    }
    let window = if state.visible {
        state.window.clone()
    } else {
        guides_window(app, &mut state)
    };
    let Some(window) = window else {
        return;
    };
    // 透明置顶窗口可能被别的东西藏起来（切桌面、全屏程序），每次命中都核一下真状态。
    if let Ok(hwnd) = window.hwnd() {
        if !hexbench_core::sys::is_window_visible(hwnd.0 as isize) {
            let _ = window.show();
            log::info!("snap-guides: was hidden, shown again");
        }
    }
    // 和格子一样走 emit_to(label)：JS 那边 listen 的 target 是字符串，对上的就是
    // AnyLabel 这一路，窗口自己的 emit 到不了。
    let _ = window.emit_to(GUIDES_LABEL, "snap-guides", guides_payload(&state, guides));
    state.last = Some(guides);
    state.last_emit = Instant::now();
}

/// 拖动 / 缩放结束：清线、收起画布；下一次拖动再显示。
pub(super) fn guides_clear() {
    let mut state = guides_state().lock().unwrap();
    state.failed = false;
    if let Some(window) = state.window.clone() {
        let _ = window.emit_to(
            GUIDES_LABEL,
            "snap-guides",
            serde_json::json!({ "v": null, "h": null }),
        );
        if state.visible {
            let _ = window.hide();
        }
    }
    state.visible = false;
    // 下一轮拖动从「没发过线」开始，第一帧一定发得出去。
    state.last = None;
}

pub(super) struct FenceSnap {
    pub(super) cfg: hexbench_core::snap::SnapConfig,
    pub(super) work: Rect,
    pub(super) others: Vec<Rect>,
}

pub(super) fn fence_snap_setup(app: &AppHandle, id: &str, start: Rect, scale: f64) -> FenceSnap {
    let desktop = desktop_snapshot(app);
    // 其他格子现在在哪：参考线要能跨过所有格子。
    let native: std::collections::HashMap<String, isize> = NATIVE_FENCES
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().map(|host| host.hwnd_map().into_iter().collect()))
        .unwrap_or_default();
    let mut others = Vec::new();
    for fence in desktop
        .fences
        .iter()
        .filter(|fence| fence.id != id && fence.visible)
    {
        let rect = native
            .get(&fence.id)
            .and_then(|hwnd| hexbench_core::sys::window_rect(*hwnd));
        if let Some(rect) = rect {
            others.push(rect);
        }
    }
    let center_x = (start.left + start.right) / 2;
    let center_y = (start.top + start.bottom) / 2;
    let work = hexbench_core::sys::monitor_at(center_x, center_y)
        .map(|monitor| monitor.work)
        .unwrap_or(start);
    FenceSnap {
        cfg: hexbench_core::snap::SnapConfig {
            enabled: desktop.snap,
            // 阈值按 DIP 定，换算成窗口所在显示器的物理像素。
            distance: (8.0 * scale).round() as i32,
            grid: if desktop.snap_grid {
                (8.0 * scale).round() as i32
            } else {
                0
            },
        },
        work,
        others,
    }
}

/// 松手后把物理矩形写回配置（归一化 + 像素两份）。卷起时不动 `h`。
pub(super) fn fence_persist_geometry(app: &AppHandle, id: &str, hwnd: isize) {
    let Some(rect) = hexbench_core::sys::window_rect(hwnd) else {
        return;
    };
    fence_persist_rect(app, id, rect);
}

/// 两种窗口共用：把一个物理矩形写回归一化坐标 + 落盘。
pub(super) fn fence_persist_rect(app: &AppHandle, id: &str, rect: Rect) {
    let center_x = rect.left + rect.width() / 2;
    let center_y = rect.top + rect.height() / 2;
    let monitor = hexbench_core::sys::monitor_at(center_x, center_y);
    let state = app.state::<AppState>();
    {
        let mut shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(fence) = shared
            .config
            .desktop
            .fences
            .iter_mut()
            .find(|fence| fence.id == id)
        else {
            return;
        };
        fence.pixel_x = rect.left;
        fence.pixel_y = rect.top;
        fence.pixel_w = rect.width();
        if !fence.rolled {
            fence.pixel_h = rect.height();
        }
        if let Some(monitor) = monitor {
            fence.monitor = monitor.device;
            let work = monitor.work;
            if work.width() > 0 && work.height() > 0 {
                fence.x = ((rect.left - work.left) as f64 / work.width() as f64).clamp(0.0, 1.0);
                fence.y = ((rect.top - work.top) as f64 / work.height() as f64).clamp(0.0, 1.0);
                fence.w = (rect.width() as f64 / work.width() as f64).clamp(0.02, 1.0);
                if !fence.rolled {
                    fence.h = (rect.height() as f64 / work.height() as f64).clamp(0.02, 1.0);
                }
            }
        }
    }
    if let Err(error) = state.persist_current() {
        log::warn!("fence {id}: geometry save failed: {error}");
    }
}
