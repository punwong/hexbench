use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, MenuItemKind, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, RunEvent, State, WebviewUrl,
    WebviewWindowBuilder, WindowEvent,
};
use tauri_plugin_autostart::ManagerExt as AutostartExt;
use tauri_plugin_updater::UpdaterExt;

/// Set only by the tray "quit" item (and app.exit calls), so the exit veto can
/// tell "the user closed the window" from "the user wants to quit".
static QUITTING: AtomicBool = AtomicBool::new(false);

/// WebView2 自带的「原生窗口遮挡」计算会在窗口被别的程序挡住一段时间后
/// 冻结渲染进程；再点回来时主线程等它恢复，窗口就变成「未响应」。
/// 设置窗口常被压在别的窗口后面，所以所有 WebView 窗口都关掉这项计算。
/// `--disable-features` 会覆盖 wry 默认带的那几个，必须一起写上。
const WEBVIEW_ARGS: &str =
    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,CalculateNativeWinOcclusion";

use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

use hexbench_core::config::{self, Config, DesktopSettings, FenceKind, FenceRule, FenceSettings, NotePin};
use hexbench_core::engine::Engine;
use hexbench_core::geometry::Region;
use hexbench_core::model::{Monitor, Rect, Side};
use hexbench_core::trigger::{Direction, Hit};

mod config_store;
mod desktop;
mod devtools;
mod directory;
mod file_actions;
mod keyboard;
mod launcher_window;
mod native_fences;
mod notes;
mod profiles;
mod quit;
mod rules;
mod settings_window;
mod snap_guides;
mod updater;
mod watcher;
mod web_layout;
mod web_panel;
mod webdav;

use desktop::{
    apply_desktop_menu, apply_fence_windows, desktop_snapshot, menu_args_handled, spawn_fence_manager,
};
#[cfg(debug_assertions)]
use devtools::spawn_selftest;
use devtools::{MAIN_THREAD_ID, spawn_ui_eval};
use file_actions::{hide_after_shell_op, shell_op_active};
use keyboard::{restore_keyboard_icon, toggle_keyboard};
use launcher_window::{
    DRAG_CANCELLED, LAUNCHER_MENU_OPEN, LAUNCHER_SHOWN_AT, LOAD_SOURCE, OVERLAY_GEN, build_launcher,
    cursor_inside_launcher, hide_launcher, now_millis, panel_visible, toggle_launcher, watch_external_drag,
};
use native_fences::{NATIVE_FENCES, native_shutdown};
use notes::{NOTE_LABEL_PREFIX, percent_decode, restore_note_pins};
use quit::request_quit;
use rules::spawn_rule_engine;
use settings_window::{MAIN_SHOW_GEN, lock_main_lifecycle, open_main_now, window_state_flags};
use snap_guides::prebuild_guides;
use updater::{PendingUpdate, update_check};
use watcher::spawn_launcher_watcher;
use web_panel::{WEB_PANEL, ensure_web_window, web_window_handle};
use webdav::now_secs;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MonitorDto {
    index: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    /// Work area (taskbar excluded): the trigger band and fence geometry use it.
    work_x: i32,
    work_y: i32,
    work_w: i32,
    work_h: i32,
    primary: bool,
    device: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RegionDto {
    monitor: usize,
    side: Side,
    edge_x: i32,
    y0: i32,
    y1: i32,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct HitDto {
    monitor: usize,
    side: Side,
    edge_x: i32,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct StatsDto {
    ticks: u64,
    fires: u64,
    failures: u64,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PointDto {
    x: i32,
    y: i32,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    keyboard_visible: bool,
    config: Option<Config>,
    monitors: Vec<MonitorDto>,
    regions: Vec<RegionDto>,
    cursor: Option<PointDto>,
    hit: Option<HitDto>,
    guard: Option<String>,
    paused: bool,
    stats: StatsDto,
    version: String,
    config_path: String,
    autostart: bool,
    desktop_count: Option<usize>,
    engine_phase: String,
    accent: Option<String>,
    hotkey_error: Option<String>,
}

struct Shared {
    config: Config,
    // A WebView may still be starting when the user unpins its note.
    pending_note_closes: std::collections::HashSet<String>,
    paused: bool,
    cursor: Option<(i32, i32)>,
    hit: Option<Hit>,
    guard: Option<String>,
    monitors: Vec<MonitorDto>,
    regions: Vec<RegionDto>,
    stats: StatsDto,
    autostart: bool,
    desktop_count: Option<usize>,
    engine_phase: String,
    accent: Option<String>,
    hotkey_error: Option<String>,
    pending_monitors: Option<Vec<Monitor>>,
}

impl Shared {
    fn new(config: Config) -> Self {
        Self {
            config,
            pending_note_closes: Default::default(),
            paused: false,
            cursor: None,
            hit: None,
            guard: None,
            monitors: Vec::new(),
            regions: Vec::new(),
            engine_phase: "idle".to_string(),
            stats: StatsDto {
                ticks: 0,
                fires: 0,
                failures: 0,
            },
            autostart: false,
            desktop_count: None,
            accent: None,
            hotkey_error: None,
            pending_monitors: None,
        }
    }
}

struct AppState {
    shared: Arc<Mutex<Shared>>,
    config_path: PathBuf,
    /// Installer bytes fetched by `update_download`, waiting for
    /// `update_install`. Kept in memory (a couple of MB) so the user can
    /// download first and restart later.
    pending_update: Mutex<Option<PendingUpdate>>,
    /// Result of the last update check, shared by every window so opening the
    /// main window does not hit the network again.
    update_status: Mutex<UpdateStatus>,
    /// 面板里点了「设置」但主窗口这会儿不在：记下要去哪一页，
    /// 等窗口（和页面）起来之后由前端来取。主窗口关掉一阵子会被销毁，
    /// 直接 emit 会发给一个还不存在的页面，用户看到的就是「点齿轮没反应」。
    pending_page: Mutex<Option<(String, Option<String>)>>,
    /// 托盘菜单：勾选项要跟着暂停状态走。
    tray_menu: Mutex<Option<Menu<tauri::Wry>>>,
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct UpdateStatus {
    version: Option<String>,
    error: Option<String>,
    checked_at: i64,
    /// 上次查到的新版本说明与日期：窗口重开时也直接能显示。
    notes: Option<String>,
    date: Option<String>,
}

#[tauri::command]
fn diagnostics(app: AppHandle, state: State<'_, AppState>) -> String {
    let mut out = String::new();
    out.push_str(&format!("HexBench {}\n", app.package_info().version));
    out.push_str(&format!(
        "when: {:?}  os: {}\n",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        std::env::consts::OS
    ));

    {
        let shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        out.push_str(&format!(
            "phase={} paused={} cursor={:?} hit={:?} guard={:?}\n",
            shared.engine_phase, shared.paused, shared.cursor, shared.hit, shared.guard
        ));
        out.push_str(&format!(
            "ticks={} fires={} sendFailures={} desktops={:?}\n",
            shared.stats.ticks, shared.stats.fires, shared.stats.failures, shared.desktop_count
        ));
        out.push_str("--- monitors ---\n");
        for monitor in &shared.monitors {
            out.push_str(&format!(
                "#{} {}x{} at {},{}{}\n",
                monitor.index,
                monitor.w,
                monitor.h,
                monitor.x,
                monitor.y,
                if monitor.primary { " (primary)" } else { "" }
            ));
        }
        out.push_str("--- config (password removed) ---\n");
        let mut config = shared.config.clone();
        config.sync.password.clear();
        config.legacy_phrases = None;
        if let Ok(text) = serde_json::to_string_pretty(&config) {
            out.push_str(&text);
            out.push('\n');
        }
    }

    if let Ok(dir) = app.path().app_log_dir() {
        let path = dir.join("HexBench.log");
        if let Ok(text) = std::fs::read_to_string(&path) {
            out.push_str("--- log tail ---\n");
            let lines: Vec<&str> = text.lines().collect();
            let start = lines.len().saturating_sub(150);
            for line in &lines[start..] {
                out.push_str(line);
                out.push('\n');
            }
        }
    }

    out
}

#[tauri::command]
fn snapshot(app: AppHandle, state: State<'_, AppState>, runtime_only: Option<bool>) -> Snapshot {
    let keyboard_visible = keyboard::is_visible(&app);
    let shared = state
        .shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    Snapshot {
        keyboard_visible,
        config: (!runtime_only.unwrap_or(false)).then(|| {
            let mut view = shared.config.clone();
            view.legacy_phrases = None;
            if !view.sync.password.is_empty() {
                view.sync.password = "saved".into();
            }
            view
        }),
        monitors: shared.monitors.clone(),
        regions: shared.regions.clone(),
        cursor: shared.cursor.map(|(x, y)| PointDto { x, y }),
        hit: shared.hit.map(|hit| HitDto {
            monitor: hit.monitor,
            side: hit.side,
            edge_x: hit.edge_x,
        }),
        guard: shared.guard.clone(),
        paused: shared.paused,
        stats: shared.stats.clone(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        config_path: state.config_path.display().to_string(),
        autostart: shared.autostart,
        desktop_count: shared.desktop_count,
        engine_phase: shared.engine_phase.clone(),
        accent: shared.accent.clone(),
        hotkey_error: shared.hotkey_error.clone(),
    }
}

/// 主题偏好：system / light / dark。面板和网页窗口自己解析 system。
#[tauri::command]
fn ui_theme_preference(state: State<'_, AppState>) -> String {
    let theme = state
        .shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .config
        .ui
        .theme;
    match theme {
        hexbench_core::config::Theme::Dark => "dark",
        hexbench_core::config::Theme::Light => "light",
        hexbench_core::config::Theme::System => "system",
    }
    .to_string()
}
/// 主题变了就主动推给常驻窗口。
///
/// 呼出面板和网页窗口是常驻的（只是 hide/show），改设置不会让它们重新加载，
/// 页面里那一次 useEffect 也就不会重跑，所以必须从这边发一段 JS 过去。
fn push_theme_to_windows(app: &AppHandle) {
    let theme = app
        .state::<AppState>()
        .shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .config
        .ui
        .theme;
    let value = match theme {
        hexbench_core::config::Theme::Dark => "dark",
        hexbench_core::config::Theme::Light => "light",
        hexbench_core::config::Theme::System => "system",
    };
    // 「跟系统」交给页面自己算：每个窗口的 prefers-color-scheme 才是它真正
    // 该看的（窗口跨显示器、系统深浅在运行中切换，都只有页面自己知道）。
    let script = format!(
        "(function(){{var p='{value}';var d=p==='dark'||(p==='system'&&window.matchMedia('(prefers-color-scheme: dark)').matches);document.documentElement.dataset.theme=d?'dark':'light';}})();"
    );
    for label in ["launcher", WEB_PANEL] {
        if label == WEB_PANEL {
            if let Some(window) = web_window_handle() {
                let _ = window.eval(&script);
            }
        } else if let Some(window) = app.get_webview_window(label) {
            let _ = window.eval(&script);
        }
    }
    // 钉住的便签是常驻窗口，改深浅主题也要当场跟上。
    for (label, window) in app.webview_windows() {
        if label.starts_with("note-") {
            let _ = window.eval(&script);
        }
    }
    // 格子是原生窗口，主题进 `Frame`，由管理器按配置重推。
    log::info!("theme: pushed {value} to launcher / web");
}

/// 手势设置和主题一样是常驻窗口的：设置页改完直接推给每个格子，
/// 不用为了换开关去重开格子。面板走 `launcher-changed` 自己重读。
fn push_gestures_to_windows(_app: &AppHandle, settings: &hexbench_core::config::GestureSettings) {
    // 格子直接投给渲染线程。
    if let Some(host) = NATIVE_FENCES.lock().ok().and_then(|slot| slot.clone()) {
        host.set_gestures(settings.clone());
    }
}

#[tauri::command(async)]
fn save_config(patch: serde_json::Value, state: State<'_, AppState>, app: AppHandle) -> Result<(), String> {
    let (before, after) = state.update_settings(|live| {
        let mut next = config::apply_patch(live, &patch)?;
        // 重新指定停靠侧时，不让上一次拖动的位置覆盖本次选择。
        if next.launcher.site_side != live.launcher.site_side {
            next.launcher.site_w = 0;
            next.launcher.site_h = 0;
        }
        if next.notes.folder != live.notes.folder && !live.notes.pinned.is_empty() {
            return Err("更换便签目录前请先关闭桌面便签".into());
        }
        Ok(next)
    })?;
    config_store::notify(&app, &before, &after);
    Ok(())
}

#[tauri::command]
fn set_paused(paused: bool, app: AppHandle, state: State<'_, AppState>) {
    state
        .shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .paused = paused;
    sync_tray_checks(&app);
}

/// Re-register every global shortcut from the config.
///
/// Shortcuts are declared in one place (`config.hotkeys`) and dispatched here,
/// so adding a tool cannot create a second, conflicting registration.
fn register_hotkeys(app: &AppHandle) {
    let (pause, launcher, keyboard) = {
        let state = app.state::<AppState>();
        let shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (
            shared.config.hotkeys.pause.clone(),
            shared.config.hotkeys.launcher.clone(),
            if shared.config.keyboard.enabled {
                shared.config.keyboard.hotkey.clone()
            } else {
                String::new()
            },
        )
    };

    let manager = app.global_shortcut();
    let _ = manager.unregister_all();

    let mut error = None;
    for (label, combo) in [
        ("暂停 / 继续", &pause),
        ("呼出面板", &launcher),
        ("虚拟键盘", &keyboard),
    ] {
        if combo.trim().is_empty() {
            continue;
        }
        if let Err(reason) = manager.register(combo.as_str()) {
            log::warn!("注册热键「{label}」{combo} 失败：{reason}");
            error = Some(format!(
                "「{label}」{combo} 注册失败，可能已被其他程序占用，换一个组合键再试"
            ));
        }
    }
    app.state::<AppState>()
        .shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .hotkey_error = error;
}

fn shortcut_matches(shortcut: &Shortcut, spec: &str) -> bool {
    use std::str::FromStr;
    Shortcut::from_str(spec)
        .map(|parsed| parsed == *shortcut)
        .unwrap_or(false)
}

/// 托盘「显示全部格子」：把配置里隐藏掉的格子一次性放回来。
fn show_all_fences(app: &AppHandle) {
    let state = app.state::<AppState>();
    let changed = {
        let mut shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut changed = false;
        for fence in shared.config.desktop.fences.iter_mut() {
            if !fence.visible {
                fence.visible = true;
                changed = true;
            }
        }
        changed
    };
    if !changed {
        return;
    }
    if let Err(error) = state.persist_current() {
        log::warn!("tray: 显示全部格子保存失败: {error}");
    }
    apply_fence_windows(app);
}

/// Toggle the pause flag from outside the UI (tray, global shortcut).
fn toggle_pause(app: &AppHandle) {
    {
        let state = app.state::<AppState>();
        let mut shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        shared.paused = !shared.paused;
    }
    sync_tray_checks(app);
}

// Only the most recent sample matters. Never enumerate displays under the engine lock.
fn sample_layout(state: &AppState) -> Vec<Monitor> {
    let mut monitors = hexbench_core::sys::enumerate_monitors();
    if !monitors.is_empty() {
        hexbench_core::sort_monitors(&mut monitors);
        let mut shared = state.shared.lock().unwrap_or_else(|e| e.into_inner());
        shared.pending_monitors = Some(monitors.clone());
    }
    monitors
}

#[tauri::command]
fn refresh_layout(state: State<'_, AppState>) {
    sample_layout(&state);
}

#[tauri::command]
fn set_autostart(enabled: bool, app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let manager = app.autolaunch();
    let result = if enabled {
        manager.enable()
    } else {
        manager.disable()
    };
    result.map_err(|error| error.to_string())?;
    state
        .shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .autostart = enabled;
    Ok(())
}

#[tauri::command]
fn open_config_folder(state: State<'_, AppState>) {
    if let Some(dir) = state.config_path.parent() {
        let _ = std::process::Command::new("explorer").arg(dir).spawn();
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct OverlayRect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct OverlayPayload {
    bands: Vec<OverlayRect>,
    zones: Vec<OverlayRect>,
}

/// Trigger zones in physical pixels, relative to the top-left of the virtual
/// screen, plus the virtual screen bounds the overlay window has to cover.
fn overlay_geometry(
    monitors: &[MonitorDto],
    regions: &[RegionDto],
    ratio: f64,
    position: hexbench_core::model::BandPosition,
) -> Option<(i32, i32, u32, u32, OverlayPayload)> {
    let origin_x = monitors.iter().map(|m| m.x).min()?;
    let origin_y = monitors.iter().map(|m| m.y).min()?;
    let right = monitors.iter().map(|m| m.x + m.w).max()?;
    let bottom = monitors.iter().map(|m| m.y + m.h).max()?;

    // A 1px line would be invisible on a real screen; draw a narrow strip just
    // inside the edge, which is still exactly the area the cursor has to touch.
    const STRIP: i32 = 10;

    let bands = monitors
        .iter()
        .flat_map(|monitor| {
            // 只画工作区：任务栏不参与触发（引擎里由 exclude_taskbar 拦着），
            // 预览也别糊在任务栏上。区域本身按整块屏算，但任务栏那一段永远不会命中。
            let height = ((monitor.work_h as f64 * ratio).round() as i32).min(monitor.work_h);
            let top = monitor.work_y;
            let bottom = monitor.work_y + monitor.work_h - height;
            let ranges: Vec<(i32, i32)> = match position {
                hexbench_core::model::BandPosition::Bottom => vec![(bottom, monitor.work_y + monitor.work_h)],
                hexbench_core::model::BandPosition::Top => vec![(top, top + height)],
                hexbench_core::model::BandPosition::Both => {
                    if top + height >= bottom {
                        vec![(top, monitor.work_y + monitor.work_h)]
                    } else {
                        vec![(top, top + height), (bottom, monitor.work_y + monitor.work_h)]
                    }
                }
            };
            ranges.into_iter().map(move |(y0, y1)| OverlayRect {
                x: monitor.x - origin_x,
                y: y0 - origin_y,
                w: monitor.w,
                h: y1 - y0,
            })
        })
        .collect();

    let zones = regions
        .iter()
        .map(|region| {
            let x = match region.side {
                Side::Left => region.edge_x,
                Side::Right => region.edge_x - STRIP + 1,
            };
            OverlayRect {
                x: x - origin_x,
                y: region.y0 - origin_y,
                w: STRIP,
                h: region.y1 - region.y0,
            }
        })
        .collect();

    Some((
        origin_x,
        origin_y,
        (right - origin_x) as u32,
        (bottom - origin_y) as u32,
        OverlayPayload { bands, zones },
    ))
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RunningAppDto {
    name: String,
    title: String,
}

/// Visible applications, for the "add to blacklist" picker.
#[tauri::command]
fn running_apps() -> Vec<RunningAppDto> {
    hexbench_core::sys::window_apps()
        .into_iter()
        .filter(|entry| entry.name != "hexbench-app.exe" && entry.name != "hexbench.exe")
        .map(|entry| RunningAppDto {
            name: entry.name,
            title: entry.title,
        })
        .collect()
}

#[tauri::command]
fn overlay_zones(state: State<'_, AppState>) -> OverlayPayload {
    let shared = state
        .shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    overlay_geometry(
        &shared.monitors,
        &shared.regions,
        shared.config.trigger.ratio,
        shared.config.trigger.position,
    )
    .map(|(_, _, _, _, payload)| payload)
    .unwrap_or(OverlayPayload {
        bands: Vec::new(),
        zones: Vec::new(),
    })
}

fn open_overlay(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    let (monitors, regions, trigger) = {
        let shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (
            shared.monitors.clone(),
            shared.regions.clone(),
            shared.config.trigger.clone(),
        )
    };

    let Some((origin_x, origin_y, width, height, payload)) =
        overlay_geometry(&monitors, &regions, trigger.ratio, trigger.position)
    else {
        log::warn!("overlay: no monitors yet");
        return Err("还没读到显示器，点「刷新」再试".to_string());
    };

    let overlay = match app.get_webview_window("overlay") {
        Some(window) => window,
        None => WebviewWindowBuilder::new(app, "overlay", WebviewUrl::App("overlay.html".into()))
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
            .map_err(|error| error.to_string())?,
    };

    if let Err(error) = overlay.set_position(PhysicalPosition::new(origin_x, origin_y)) {
        log::warn!("overlay: set_position failed: {error}");
        return Err(error.to_string());
    }
    if let Err(error) = overlay.set_size(PhysicalSize::new(width, height)) {
        log::warn!("overlay: set_size failed: {error}");
        return Err(error.to_string());
    }
    if let Err(error) = overlay.set_ignore_cursor_events(true) {
        log::warn!("overlay: set_ignore_cursor_events failed: {error}");
        return Err(error.to_string());
    }
    if let Err(error) = overlay.show() {
        log::warn!("overlay: show failed: {error}");
        return Err(error.to_string());
    }
    log::info!(
        "overlay: shown at {origin_x},{origin_y} {width}x{height} ({} bands, {} zones)",
        payload.bands.len(),
        payload.zones.len()
    );
    if let Err(error) = overlay.emit("overlay-zones", payload) {
        // 交不过去就别把它晾在屏幕上。
        let _ = overlay.hide();
        return Err(error.to_string());
    }

    // 每次预览一个编号：5 秒内又点了一次，让后一次自己收尾，前一次的定时器
    // 不能把刚显示的预览关掉。
    let generation = OVERLAY_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let handle = overlay.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(5000));
        if OVERLAY_GEN.load(Ordering::SeqCst) != generation {
            return;
        }
        let _ = handle.hide();
    });

    Ok(())
}

#[tauri::command]
fn show_trigger_overlay(app: AppHandle) -> Result<(), String> {
    // Building a WebView2 window re-enters the event loop: doing it on the
    // command thread deadlocks the window creation, which is why the overlay
    // used to appear as an invisible 800x600 window and nothing else.
    thread::spawn(move || {
        if let Err(error) = open_overlay(&app) {
            log::warn!("overlay: {error}");
        }
    });
    Ok(())
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PickedApp {
    name: String,
    title: String,
    class: String,
}

/// Let the user click any window to pick it.
#[tauri::command]
fn pick_app(app: AppHandle) {
    thread::spawn(move || {
        // The click that invoked this command is still held down; wait for the
        // release so the pick is a separate press.
        while hexbench_core::sys::mouse_button_down() {
            thread::sleep(Duration::from_millis(30));
        }
        for _ in 0..800 {
            if hexbench_core::sys::mouse_button_down() {
                thread::sleep(Duration::from_millis(70));
                if let Some(info) = hexbench_core::sys::window_under_cursor() {
                    let _ = app.emit(
                        "app-picked",
                        PickedApp {
                            name: info.process,
                            title: info.title,
                            class: info.class,
                        },
                    );
                }
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
    });
}

/// Hide every window we own, cheapest way to clear the screen before exiting.
fn hide_all_windows(app: &AppHandle) {
    for label in ["main", "launcher", "overlay"] {
        if let Some(window) = app.get_webview_window(label) {
            let _ = window.hide();
        }
    }
    if let Some(host) = NATIVE_FENCES.lock().ok().and_then(|slot| slot.clone()) {
        host.sync(Vec::new());
    }
}

/// 主线程（或正在等主线程的调用方）当前进行到哪一步窗口操作。
///
/// 窗口 API 从别的线程调用时是「排队给主线程 + 阻塞等」的，所以主线程一旦卡在
/// 某个调用里，光看日志只能知道上一步成了、这一步没成。这个标记由调用方在
/// 进调用之前置上，看门狗发现主线程不应答时把它打出来，就能定位到具体调用。
static MAIN_OP: AtomicU32 = AtomicU32::new(0);

fn op(id: u32) {
    MAIN_OP.store(id, Ordering::Relaxed);
}

fn op_name(id: u32) -> &'static str {
    match id {
        0 => "idle",
        1 => "place_launcher",
        2 => "launcher.show",
        3 => "push_theme",
        4 => "web.place",
        5 => "web.show",
        6 => "launcher.set_focus",
        7 => "sync_web_side",
        8 => "site.place+show",
        9 => "emit launcher-shown",
        10 => "store_panel_size",
        11 => "launcher.hide",
        12 => "store_web_geometry",
        13 => "web.hide",
        14 => "close_site_window",
        15 => "read config",
        16 => "web.sync_web_side(hide)",
        17 => "force_foreground",
        _ => "?",
    }
}

/// Note how long the event loop is unavailable, so a "frozen" report can be
/// traced instead of guessed at.
/// 粘贴到对话框的图片存这里：%LOCALAPPDATA%io.github.hexbenchpaste。
///
/// 只留最近 20 张：它们是交给对话框的临时文件，攒着没用。
fn paste_dir() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    let dir = PathBuf::from(base).join("io.github.hexbench").join("paste");
    std::fs::create_dir_all(&dir).ok()?;
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(&dir)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("png") {
                return None;
            }
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((modified, path))
        })
        .collect();
    if files.len() > 20 {
        files.sort_by_key(|(time, _)| *time);
        for (_, path) in files.iter().take(files.len() - 20) {
            let _ = std::fs::remove_file(path);
        }
    }
    Some(dir)
}

fn spawn_stall_watchdog(app: AppHandle) {
    thread::spawn(move || {
        loop {
            thread::sleep(Duration::from_millis(1000));
            let (tx, rx) = std::sync::mpsc::channel();
            let started = Instant::now();
            if app
                .run_on_main_thread(move || {
                    let _ = tx.send(());
                })
                .is_ok()
            {
                let _ = rx.recv_timeout(Duration::from_secs(5));
            }
            let waited = started.elapsed();
            if waited > Duration::from_millis(400) {
                log::warn!(
                    "ui: main thread busy {} ms (stuck in {})",
                    waited.as_millis(),
                    op_name(MAIN_OP.load(Ordering::Relaxed))
                );
            }
        }
    });
}

/// Start moving the window from the custom title bar.
#[tauri::command]
fn begin_drag(window: tauri::WebviewWindow) {
    if let Ok(hwnd) = window.hwnd() {
        hexbench_core::sys::start_manual_drag(hwnd.0 as isize);
    }
}

/// Just the trigger state, for the live highlight in the layout diagram.
/// The full snapshot is too heavy to drive that at 12 fps.
#[tauri::command]
fn hit_state(state: State<'_, AppState>) -> (Option<HitDto>, Option<String>, String) {
    let shared = state
        .shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    (
        shared.hit.map(|hit| HitDto {
            monitor: hit.monitor,
            side: hit.side,
            edge_x: hit.edge_x,
        }),
        shared.guard.clone(),
        shared.engine_phase.clone(),
    )
}

#[tauri::command]
fn create_virtual_desktop(state: State<'_, AppState>) -> Result<(), String> {
    let origin = hexbench_core::sys::virtual_desktop_state().map(|(_, index)| index);
    if !hexbench_core::sys::create_virtual_desktop() {
        return Err("发送快捷键失败：前台可能是管理员窗口".to_string());
    }

    // Windows appends the new desktop to the end of the strip and switches to
    // it, so "come back" is not always one step to the left: it is as many steps
    // as there are desktops to the right of where the user was.
    let shared = Arc::clone(&state.shared);
    std::thread::spawn(move || {
        let mut steps = None;
        for _ in 0..12 {
            std::thread::sleep(Duration::from_millis(250));
            let Some((count, index)) = hexbench_core::sys::virtual_desktop_state() else {
                continue;
            };
            let Some(origin_index) = origin else { break };
            if index != origin_index && count >= origin_index {
                // Appended at the end → walk back the whole tail; if some other
                // build inserts next to the origin, one step is enough.
                steps = Some(if index == count { count - origin_index } else { 1 });
                break;
            }
        }

        if let Some(steps) = steps {
            std::thread::sleep(Duration::from_millis(250));
            for _ in 0..steps {
                let _ = hexbench_core::sys::send_desktop_switch(Direction::Prev);
                std::thread::sleep(Duration::from_millis(320));
            }
        }

        if let Some(count) = hexbench_core::sys::virtual_desktop_count() {
            shared.lock().unwrap().desktop_count = Some(count);
        }
    });

    Ok(())
}

fn open_main(app: &AppHandle) {
    // Same rule as the launcher panel: never build a webview inside an
    // event-loop callback (tray menu, single-instance hand-off), it re-enters
    // the loop and deadlocks. A worker thread is safe.
    let handle = app.clone();
    thread::spawn(move || open_main_now(&handle));
}

/// Refresh the update status when the window is opened, at most every couple of
/// minutes: a release published a minute ago should not wait for the timer.
fn check_update_if_stale(app: &AppHandle) {
    let stale = {
        let state = app.state::<AppState>();
        let status = state.update_status.lock().unwrap();
        status.checked_at > 0 && now_secs() - status.checked_at > 120
    };
    if !stale {
        return;
    }
    let handle = app.clone();
    thread::spawn(move || {
        let _ = tauri::async_runtime::block_on(update_check(handle));
    });
}

/// 光标所在显示器的缩放比例（物理像素 ÷ 逻辑像素）。
///
/// `work_area_at` 返回的是**物理**像素，而窗口的尺寸 / 位置接口按**逻辑**值
/// 使用；两边不换算，125% / 150% 缩放下算出来的位置会跑到屏幕外，或者面板
/// 一次比一次小。
fn scale_at_cursor(app: &AppHandle) -> f64 {
    let (x, y) = hexbench_core::sys::cursor_position();
    app.monitor_from_point(x as f64, y as f64)
        .ok()
        .flatten()
        .map(|monitor| monitor.scale_factor())
        .unwrap_or(1.0)
}

fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let paused = {
        let state = app.state::<AppState>();
        let shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        shared.paused
    };
    let open = MenuItem::with_id(app, "open", "打开主界面", true, None::<&str>)?;
    let pause = CheckMenuItem::with_id(app, "pause", "暂停边缘切换", true, paused, None::<&str>)?;
    let show_all = MenuItem::with_id(app, "show-all", "显示全部格子", true, None::<&str>)?;
    let separator_a = PredefinedMenuItem::separator(app)?;
    let separator_b = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[&open, &separator_a, &pause, &show_all, &separator_b, &quit],
    )?;
    *app.state::<AppState>().tray_menu.lock().unwrap() = Some(menu.clone());

    let icon = match app.default_window_icon() {
        Some(icon) => icon.clone(),
        None => tauri::image::Image::from_bytes(include_bytes!("../icons/32x32.png"))?,
    };

    TrayIconBuilder::with_id("main")
        .icon(icon)
        .tooltip("HexBench")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => open_main(app),
            "quit" => request_quit(app),
            "pause" => toggle_pause(app),
            "show-all" => show_all_fences(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                open_main(tray.app_handle());
            }
        })
        .build(app)?;

    Ok(())
}

/// 托盘勾选跟着状态走：热键和设置页也能改暂停开关。
fn sync_tray_checks(app: &AppHandle) {
    let menu = app.state::<AppState>().tray_menu.lock().unwrap().clone();
    let Some(menu) = menu else {
        return;
    };
    let paused = {
        let state = app.state::<AppState>();
        let shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        shared.paused
    };
    if let Some(MenuItemKind::Check(item)) = menu.get("pause") {
        let _ = item.set_checked(paused);
    }
}

/// 格子是不是被「双击桌面收起」有意藏起来了。
///
/// 置位期间看门狗不许把它们重新显示出来（平时它负责把藏起来的格子捞回来，
/// 那是 Win+D 和异常隐藏的兜底）。
static FENCES_RESTING: AtomicBool = AtomicBool::new(false);

/// 显示 / 隐藏所有桌面格子。
fn set_fences_visible(visible: bool) {
    FENCES_RESTING.store(!visible, Ordering::SeqCst);
    let host = NATIVE_FENCES.lock().ok().and_then(|slot| slot.clone());
    let Some(host) = host else {
        log::warn!(
            "desktop: no native fences to {}",
            if visible { "show" } else { "hide" }
        );
        return;
    };
    let hwnds = host.hwnds();
    log::info!(
        "desktop: fences {} -> {} window(s)",
        if visible { "show" } else { "hide" },
        hwnds.len()
    );
    for hwnd in hwnds {
        hexbench_core::sys::set_window_visible(hwnd, visible);
    }
}

/// 双击桌面空白处隐藏 / 恢复桌面图标和格子。
///
/// 用轮询而不是鼠标钩子：每 20ms 看一眼左键状态，两次按下间隔 ≤450ms、位置几乎
/// 没变就算双击。点图标要靠 Shell 的选中数排除——第二次按下时上一次点击已经完成，
/// 如果它选中了图标（选中数 > 0），那是在双击图标，交给 Explorer 处理。
fn spawn_desktop_double_click(shared: Arc<Mutex<Shared>>) {
    thread::spawn(move || {
        let mut was_down = false;
        let mut last: Option<(Instant, i32, i32)> = None;
        loop {
            thread::sleep(Duration::from_millis(20));
            let enabled = shared
                .lock()
                .map(|state| state.config.desktop.hide_icons_on_double_click)
                .unwrap_or(false);
            let down = enabled && hexbench_core::sys::left_button_down();
            if down && !was_down {
                let (x, y) = hexbench_core::sys::cursor_position();
                let on_desktop = hexbench_core::sys::is_desktop_at(x, y);
                // 第一次点击之后有没有选中图标：有就说明点在图标上，交给 Explorer。
                let selected = if on_desktop {
                    hexbench_core::sys::desktop_selection_count()
                } else {
                    0
                };
                if on_desktop && selected == 0 {
                    let now = Instant::now();
                    let repeated = last.is_some_and(|(at, px, py)| {
                        now.duration_since(at) <= Duration::from_millis(450)
                            && (x - px).abs() <= 6
                            && (y - py).abs() <= 6
                    });
                    if repeated {
                        last = None;
                        // 图标和格子一起收起来 / 一起放出来。
                        let was_hidden = hexbench_core::sys::desktop_icons_hidden();
                        if let Err(error) = hexbench_core::sys::toggle_desktop_icons() {
                            log::warn!("desktop: toggle icons failed: {error}");
                        }
                        set_fences_visible(was_hidden);
                        log::info!("desktop: double-click -> fences visible={was_hidden}");
                    } else {
                        last = Some((now, x, y));
                    }
                } else {
                    last = None;
                }
            }
            was_down = down;
        }
    });
}

fn spawn_engine(shared: Arc<Mutex<Shared>>) {
    thread::spawn(move || {
        let initial = shared.lock().unwrap().config.clone();
        let mut engine = Engine::new(initial, false);
        let mut tick_count: u64 = 0;
        let mut last_guard: Option<String> = None;

        loop {
            tick_count += 1;
            let (desired, layout, paused, poll_ms) = {
                let mut state = shared.lock().unwrap_or_else(|e| e.into_inner());
                let layout = state.pending_monitors.take();
                let live = &state.config;
                let current = engine.config();
                let changed = live.enabled != current.enabled
                    || live.trigger != current.trigger
                    || live.guard != current.guard;
                let desired = changed.then(|| Config {
                    enabled: live.enabled,
                    trigger: live.trigger.clone(),
                    guard: live.guard.clone(),
                    ..Config::default()
                });
                (desired, layout, state.paused, live.trigger.poll_ms)
            };
            if let Some(next) = desired {
                engine.set_config(next);
            }

            if layout.is_some_and(|monitors| engine.update_monitors(monitors)) {
                log::info!(
                    "edge: layout changed: {} ({} regions)",
                    hexbench_core::config::display_summary(engine.monitors()),
                    engine.regions().len()
                );
            }

            let tick = if paused {
                engine.reset();
                None
            } else {
                Some(engine.tick())
            };

            {
                let mut state = shared.lock().unwrap();
                match tick {
                    Some(tick) => {
                        state.cursor = tick.cursor;
                        state.hit = tick.hit;
                        state.guard = tick.guard.map(str::to_string);
                    }
                    None => {
                        state.cursor = hexbench_core::sys::cursor_pos();
                        state.hit = None;
                        state.guard = Some("paused".to_string());
                    }
                }

                state.engine_phase = engine.phase().to_string();
                if let Some(tick) = &tick {
                    if let Some(fire) = tick.fire {
                        log::info!(
                            "fire {:?} at {}ms (desktops={:?})",
                            fire.hit.side,
                            fire.at_ms,
                            state.desktop_count
                        );
                    }
                }
                if tick.is_some() {
                    let guard_now = state.guard.clone();
                    if guard_now != last_guard {
                        log::info!("guard {:?} -> {:?}", last_guard, guard_now);
                        if guard_now.as_deref() == Some("fullscreen")
                            || guard_now.as_deref() == Some("fullscreen-rect")
                        {
                            if let Some(info) = hexbench_core::sys::foreground_window_info() {
                                log::info!(
                                    "  fullscreen window: {} | {} | {}",
                                    info.process,
                                    info.class,
                                    info.title
                                );
                            }
                        }
                        last_guard = guard_now;
                    }
                }
                state.monitors = engine
                    .monitors()
                    .iter()
                    .enumerate()
                    .map(|(index, monitor)| monitor_dto(index, monitor))
                    .collect();
                state.regions = engine.regions().iter().map(region_dto).collect();

                let stats = engine.stats();
                state.stats = StatsDto {
                    ticks: stats.ticks,
                    fires: stats.fires,
                    failures: stats.send_failures,
                };

                // Explorer updates the registry when desktops are created or
                // removed; twice a second is plenty and avoids doing it per tick.
                if tick_count % 40 == 1 {
                    state.desktop_count = hexbench_core::sys::virtual_desktop_count();
                }
            }

            thread::sleep(Duration::from_millis(poll_ms.max(10)));
        }
    });
}

fn monitor_dto(index: usize, monitor: &Monitor) -> MonitorDto {
    MonitorDto {
        index,
        x: monitor.rect.left,
        y: monitor.rect.top,
        w: monitor.rect.width(),
        h: monitor.rect.height(),
        work_x: monitor.work.left,
        work_y: monitor.work.top,
        work_w: monitor.work.width(),
        work_h: monitor.work.height(),
        primary: monitor.primary,
        device: monitor.device.clone(),
    }
}

fn region_dto(region: &Region) -> RegionDto {
    RegionDto {
        monitor: region.monitor,
        side: region.side,
        edge_x: region.edge_x,
        y0: region.y0,
        y1: region.y1,
    }
}

pub fn run() {
    // 必须在任何窗口创建之前：OLE 拖放目标要在这个线程上注册。
    hexbench_core::sys::init_ole();
    // 记下主线程：拖放目标登记到了别的线程上就是卡死的隐患（见 debug_drop_targets）。
    MAIN_THREAD_ID.store(hexbench_core::sys::current_thread_id(), Ordering::Relaxed);
    // A GUI build has no console; keep the last panic where a bug report can
    // find it instead of dying silently with 0xC0000409.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let text = format!("{info}\n");
        let path = std::env::temp_dir().join("hexbench-panic.log");
        let _ = std::fs::write(&path, text.as_bytes());
        default_hook(info);
    }));
    let config_path = config::default_path().unwrap_or_else(|| PathBuf::from("config.json"));
    let (mut loaded, source) = config::load(&config_path);
    if let Err(error) = config::archive_phrases(&config_path, &mut loaded) {
        log::warn!("旧快捷语归档未完成，保留原配置字段：{error}");
    }
    LOAD_SOURCE.set(source).ok();
    if !config_path.exists() {
        let _ = config::save(&config_path, &loaded);
    }

    let shared = Arc::new(Mutex::new(Shared::new(loaded)));
    let engine_shared = shared.clone();

    let context = tauri::generate_context!();
    if let Err(error) = settings_window::wait_for_dev_server(context.config().build.dev_url.as_ref()) {
        eprintln!("{error}");
        return;
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // `hexbench-app --overlay` is a convenience for scripts and for
            // checking the zones without opening the window first.
            if args.iter().any(|arg| arg == "--quit") {
                request_quit(app);
            } else if args.iter().any(|arg| arg == "--overlay") {
                let handle = app.clone();
                thread::spawn(move || {
                    let _ = open_overlay(&handle);
                });
            } else if menu_args_handled(app, &args) {
                // 桌面右键菜单转发过来的动作（建格子 / 切换显示 / 设置页）。
            } else {
                open_main(app);
            }
        }))
        .plugin(
            tauri_plugin_log::Builder::new()
                // Info is plenty: the diagnostic export ships the tail of this
                // file, and dependency TRACE output (certificate dumps, HTTP
                // internals) would drown our own lines.
                .level(log::LevelFilter::Info)
                .level_for("rustls", log::LevelFilter::Warn)
                .level_for("reqwest", log::LevelFilter::Warn)
                .level_for("hyper", log::LevelFilter::Warn)
                .level_for("hyper_util", log::LevelFilter::Warn)
                .level_for("tao", log::LevelFilter::Warn)
                .level_for("wry", log::LevelFilter::Warn)
                .build(),
        )
        .plugin(
            tauri_plugin_window_state::Builder::default()
                // 呼出面板和触发提示各自记几何，别让插件恢复旧尺寸；
                // 便签的几何存在配置的 notes.pinned 里，也不需要插件插手。
                .with_filter(|label| {
                    label != "overlay"
                        && label != "launcher"
                        && !label.starts_with(NOTE_LABEL_PREFIX)
                })
                // The window is frameless by design: restoring a saved
                // "decorated" flag would bring the system title bar back.
                // 可见性也不恢复：主窗口先藏着建、页面画好才显示，
                // 插件抢先在它还是白框的时候 `show()` 出来（见 window_state_flags）。
                .with_state_flags(window_state_flags())
                .build(),
        )
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    if event.state != ShortcutState::Pressed {
                        return;
                    }
                    let (pause, launcher, keyboard_hotkey) = {
                        let state = app.state::<AppState>();
                        let shared = state.shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                        (
                            shared.config.hotkeys.pause.clone(),
                            shared.config.hotkeys.launcher.clone(),
                            shared.config.keyboard.hotkey.clone(),
                        )
                    };
                    if shortcut_matches(shortcut, &pause) {
                        toggle_pause(app);
                    } else if shortcut_matches(shortcut, &launcher) {
                        toggle_launcher(app);
                    } else if shortcut_matches(shortcut, &keyboard_hotkey) {
                        toggle_keyboard(app);
                    }
                })
                .build(),
        )
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--autostart"]),
        ))
        .manage(AppState {
            shared,
            config_path,
            pending_update: Mutex::new(None),
            update_status: Mutex::new(UpdateStatus::default()),
            pending_page: Mutex::new(None),
            tray_menu: Mutex::new(None),
        })
        // 图标直接从磁盘给 WebView：`http://hbicon.localhost/<缓存键>`。
        // 走协议比把 base64 塞进 IPC 省得多——解码和缓存都交给引擎。
        .register_uri_scheme_protocol("hbicon", |_app, request| {
            let key = request.uri().path().trim_start_matches('/');
            let body = hexbench_core::icons::cache_file(key)
                .and_then(|file| std::fs::read(file).ok())
                .unwrap_or_default();
            let status = if body.is_empty() { 404 } else { 200 };
            tauri::http::Response::builder()
                .status(status)
                .header("Content-Type", "image/png")
                // 键里带了修改时间，内容不会再变。
                .header("Cache-Control", "public, max-age=31536000, immutable")
                // <img> 不需要 CORS，但 fetch 要：自动化测试/调试时能直接读回图标。
                .header("Access-Control-Allow-Origin", "*")
                .body(body)
                .unwrap_or_else(|_| tauri::http::Response::new(Vec::new()))
        })
        // 便签里的图片给原图：`http://hbnote.localhost/<文件名>`。
        // 不放进 Markdown 的 base64：一条笔记几张图会让正文变得没法读。
        .register_uri_scheme_protocol("hbnote", |app, request| {
            let name = percent_decode(request.uri().path().trim_start_matches('/'));
            let root = app
                .app_handle()
                .state::<AppState>()
                .shared
                .lock()
                .map(|shared| shared.config.notes.folder.clone())
                .unwrap_or_default();
            let body = hexbench_core::notes::resolve_root(&root)
                .ok()
                .and_then(|root| hexbench_core::notes::image_file(&root, &name))
                .and_then(|file| std::fs::read(file).ok())
                .unwrap_or_default();
            let status = if body.is_empty() { 404 } else { 200 };
            tauri::http::Response::builder()
                .status(status)
                .header("Content-Type", hexbench_core::notes::image_mime(&name))
                // 文件名带内容哈希；同名改内容的概率很低，短缓存够了。
                .header("Cache-Control", "public, max-age=86400")
                .header("Access-Control-Allow-Origin", "*")
                .body(body)
                .unwrap_or_else(|_| tauri::http::Response::new(Vec::new()))
        })
        .invoke_handler(tauri::generate_handler![
            snapshot,
            quit::quit_saved,
            diagnostics,
            save_config,
            ui_theme_preference,
            set_paused,
            refresh_layout,
            set_autostart,
            open_config_folder,
            create_virtual_desktop,
            hit_state,
            begin_drag,
            overlay_zones,
            show_trigger_overlay,
            running_apps,
            watcher::dismiss_launcher,
            directory::launcher_categories,
            directory::launcher_categories_at,
            file_actions::launcher_items,
            file_actions::launcher_items_stream,
            file_actions::launcher_pick_folder,
            profiles::profile_capture,
            profiles::profile_apply,
            profiles::profile_delete,
            profiles::profile_rename,
            keyboard::keyboard_toggle,
            keyboard::keyboard_hide,
            keyboard::keyboard_send,
            keyboard::keyboard_send_macro,
            keyboard::keyboard_lock_state,
            keyboard::keyboard_icon_click,
            keyboard::keyboard_icon_drag,
            keyboard::keyboard_append_macro,
            file_actions::launcher_open,
            file_actions::launcher_begin_drag,
            file_actions::launcher_context_menu,
            file_actions::launcher_background_menu,
            file_actions::launcher_trash,
            file_actions::launcher_undo,
            file_actions::launcher_clipboard_copy,
            file_actions::launcher_paste,
            file_actions::launcher_rename,
            directory::open_settings,
            directory::take_pending_page,
            directory::launcher_set_drop_target,
            watcher::launcher_watch_dir,
            notes::notes_list,
            notes::notes_read,
            notes::notes_create,
            notes::notes_save,
            notes::notes_delete,
            notes::notes_import_images,
            notes::notes_prepare_images,
            notes::notes_copy_images,
            notes::notes_folder,
            notes::notes_default_folder,
            notes::notes_open_folder,
            notes::notes_delete_selected,
            notes::notes_send,
            notes::notes_copy_text,
            notes::notes_pin,
            notes::notes_unpin,
            notes::notes_pinned,
            notes::open_url,
            notes::note_state,
            notes::note_ready,
            notes::note_take_close,
            notes::note_unpin,
            notes::note_geometry,
            notes::note_roll,
            notes::note_rolled,
            file_actions::launcher_new_folder,
            file_actions::launcher_create_dir,
            web_panel::launcher_set_web_mode,
            web_panel::launcher_open_site,
            web_panel::launcher_close_site,
            web_panel::launcher_site_nav,
            web_panel::site_title,
            web_panel::site_icon,
            web_panel::web_panel_show,
            web_panel::web_side_state,
            web_panel::web_side_toggle,
            web_panel::web_panel_hide,
            web_panel::web_page_open,
            web_panel::web_page_nav,
            web_panel::launcher_web_sites,
            web_panel::launcher_site_bounds,
            devtools::selftest_report,
            devtools::debug_probe,
            devtools::debug_drop_targets,
            devtools::debug_native_state,
            devtools::debug_main_desktop,
            devtools::debug_navigate_dialog,
            devtools::debug_desktop_icons,
            devtools::debug_native_bench,
            devtools::debug_native_drop_target,
            directory::launcher_save_location,
            file_actions::launcher_icons,
            directory::launcher_save_view,
            file_actions::launcher_usage,
            directory::launcher_move_into,
            directory::launcher_copy_into,
            directory::launcher_refocus,
            file_actions::cache_stats,
            file_actions::cache_clear,
            file_actions::launcher_clear_folder,
            file_actions::launcher_save_folders,
            file_actions::launcher_save_category_order,
            webdav::sync_test,
            webdav::sync_save,
            webdav::sync_push,
            webdav::sync_pull,
            updater::update_check,
            updater::update_status,
            updater::update_download,
            updater::update_install,
            pick_app,
            desktop::fence_create,
            desktop::fence_create_box,
            desktop::fence_delete,
            desktop::fence_box_info,
            desktop::fence_known_folders,
            rules::fence_rule_preview,
            rules::fence_rule_run,
            desktop::fence_set_enabled,
            desktop::fence_set_appearance,
            desktop::fence_update,
            watcher::fence_watch_path,
            watcher::fence_path_exists,
        ])
        .setup(move |app| {
            let handle = app.handle().clone();
            for note in hexbench_core::config::take_notes() {
                log::warn!("{note}");
            }
            match LOAD_SOURCE.get() {
                Some(hexbench_core::config::LoadSource::Backup) => {
                    log::warn!("config: 主配置读取失败，已经回退到备份");
                }
                Some(hexbench_core::config::LoadSource::Default) => {
                    log::info!("config: 没有可用配置，以默认值启动");
                }
                _ => {}
            }
            build_tray(&handle)?;

            let enabled = handle.autolaunch().is_enabled().unwrap_or(false);
            {
                let state = app.state::<AppState>();
                let mut shared = state.shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                shared.autostart = enabled;
                shared.accent = hexbench_core::sys::accent_color();
            }

            spawn_engine(engine_shared.clone());
            spawn_desktop_double_click(engine_shared.clone());
            // 虚拟键盘：按配置决定启动时要不要摆出悬浮图标。
            restore_keyboard_icon(&handle);

            // 系统「打开」对话框里 Ctrl+V 直接贴剪贴板里的图片（上传框的常见痛点）。
            if let Some(dir) = paste_dir() {
                hexbench_core::sys::spawn_dialog_paste_watcher(dir);
            }

            let args: Vec<String> = std::env::args().collect();
            // 从右键菜单启动时：动作在后台做，不弹设置窗口。
            let menu_action = menu_args_handled(&handle, &args);

            register_hotkeys(&handle);
            spawn_stall_watchdog(handle.clone());

            // Manual launch shows the window; only the autostart entry stays
            // in the tray (the plan's "开机自启绝不弹窗"). 右键菜单进来的
            // 也一样：它是来建格子 / 切换显示的，不该顺手弹出设置窗口。
            let started_by_autostart = args.iter().any(|arg| arg == "--autostart");
            if !started_by_autostart && !menu_action {
                // Setup runs before the event loop, so building here is safe.
                open_main_now(&handle);
            }
                    spawn_launcher_watcher(handle.clone());
            // 桌面格子：窗口在管理器线程上建（不占启动主线程、也不在 UI 线程
            // 重入消息循环），配置里有格子时才真正建窗。
            spawn_fence_manager(handle.clone());
            // 整理规则：启动时收一次（关掉应用期间进到桌面 / 下载里的文件），
            // 之后由 watcher 的目录变化触发。
            spawn_rule_engine(handle.clone());

            // 桌面右键菜单：按配置对一遍注册表。打开时每次都重写，应用换了
            // 目录 / 升级之后菜单指向的仍是当前 exe；关掉时只在自己装过的时候删。
            let menu_wanted = desktop_snapshot(&handle).context_menu;
            if menu_wanted || hexbench_core::desktop_menu::is_installed() {
                if let Err(error) = apply_desktop_menu(menu_wanted) {
                    log::warn!("desktop menu: sync failed: {error}");
                }
            }

            #[cfg(debug_assertions)]
            spawn_selftest(handle.clone());
            spawn_ui_eval(handle.clone());

            // A tray app can run for days: checking only at launch would mean
            // "restart to find out you have an update". latest.json is a few
            // hundred bytes, so a ten-minute poll costs nothing and gets a
            // release in front of people well inside the hour.
            let check_handle = handle.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_secs(3));
                loop {
                    let _ = tauri::async_runtime::block_on(update_check(check_handle.clone()));
                    thread::sleep(Duration::from_secs(10 * 60));
                }
            });

            // 面板窗口在主线程上先建好（隐藏）：OLE 拖放目标必须挂在创建窗口的
            // 那个线程上，工作线程建完就退出，注册会失效 —— 表现就是外部拖进来
            // 的文件被系统送给下面的主窗口。
            if app
                .state::<AppState>()
                .shared
                .lock()
                .unwrap()
                .config
                .launcher
                .enabled
            {
        // 网页窗口也在启动时预建（隐藏）：创建窗口必须在启动阶段的主线程，
        // 运行中创建会得到「有外壳、没注册」的窗口（自测已验证）。
        // 设置里关掉内置网页就一个 WebView 都不建（这正是那个开关的承诺，
        // 之前没照做：web.html 照样加载，还自动打开了第一个站点）。
        let web_enabled = app
            .state::<AppState>()
            .shared
            .lock()
            .map(|shared| shared.config.launcher.web_enabled)
            .unwrap_or(false);
        if web_enabled {
            if let Err(error) = ensure_web_window(app.handle()) {
                log::warn!("web: pre-build failed: {error}");
            }
            // visible(false) 在透明/无边框窗口上不一定生效，补一次隐藏
            if let Some(web) = web_window_handle() {
                let _ = web.hide();
            }
        } else {
            log::info!("web: disabled in settings, no webview built");
        }
        if let Some(window) = build_launcher(app.handle()) {
                    let _ = window.hide();
                }
            }
            // 吸附参考线的画布同样在启动阶段预建（隐藏）：运行中建出来的窗口没有 webview。
            prebuild_guides(app.handle());
            // 上次钉在桌面上的便签：窗口在后台线程里建，不拖慢启动。
            restore_note_pins(app.handle().clone());
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::DragDrop(drop) = event {
                // Handle framework fallback events before starting the launcher watcher.
                if window.label().starts_with(NOTE_LABEL_PREFIX) {
                    if let tauri::DragDropEvent::Drop { paths, .. } = drop {
                        notes::deliver_drop(window.app_handle(), window.label(), paths);
                    }
                    return;
                }
                if let tauri::DragDropEvent::Drop { paths, .. } = drop {
                    let (x, y) = hexbench_core::sys::cursor_position();
                    if let Some(label) = notes::note_at(window.app_handle(), x, y) {
                        notes::deliver_drop(window.app_handle(), &label, paths);
                        return;
                    }
                }
                // Polling only updates hover state. Only Drop supplies file paths.
                if let tauri::DragDropEvent::Enter { .. } = drop {
                    if hexbench_core::drop_target::is_dragging_out() {
                        return;
                    }
                    watch_external_drag(window.app_handle().clone());
                }
                // Windows 上拖放目标只挂在第一个 webview 上，事件会全部报给主窗口。
                // 所以只要面板开着、光标又在面板里，就先交给面板处理。
                let app = window.app_handle();
                if let Some(launcher) = app.get_webview_window("launcher") {
                    if panel_visible(&launcher).unwrap_or(false) {
                        let frame = launcher.outer_position().ok().zip(launcher.inner_size().ok());
                        if let Some((position, size)) = frame {
                            let (cursor_x, cursor_y) = hexbench_core::sys::cursor_position();
                            let inside = cursor_x >= position.x
                                && cursor_y >= position.y
                                && cursor_x < position.x + size.width as i32
                                && cursor_y < position.y + size.height as i32;
                            if inside {
                                // 界面按客户区坐标找元素。
                                let (client_x, client_y) = launcher
                                    .hwnd()
                                    .ok()
                                    .map(|handle| {
                                        hexbench_core::sys::screen_to_client(
                                            handle.0 as isize,
                                            cursor_x,
                                            cursor_y,
                                        )
                                    })
                                    .unwrap_or((cursor_x, cursor_y));
                                match drop {
                                    tauri::DragDropEvent::Enter { .. }
                                    | tauri::DragDropEvent::Over { .. } => {
                                        let _ = app.emit_to(
                        "launcher",
                        "launcher-drag-pos",
                                            serde_json::json!({ "x": client_x, "y": client_y }),
                                        );
                                    }
                                    tauri::DragDropEvent::Drop { paths, .. } => {
                                        let list: Vec<String> = paths
                                            .iter()
                                            .map(|path| path.to_string_lossy().to_string())
                                            .collect();
                                        let _ = app.emit(
                                            "launcher-dropped",
                                            serde_json::json!({
                                                "x": client_x,
                                                "y": client_y,
                                                "paths": list,
                                                "copy": hexbench_core::sys::ctrl_down(),
                                            }),
                                        );
                                    }
                                    tauri::DragDropEvent::Leave => {
                                        // 光标还在面板里却收到 Leave：Esc 取消了拖拽。
                                        if cursor_inside_launcher(app) {
                                            DRAG_CANCELLED.store(true, Ordering::SeqCst);
                                        }
                                        let _ = app.emit_to("launcher", "launcher-drag-leave", ());
                                    }
                                    _ => {}
                                }
                                return;
                            }
                        }
                    }
                }
                if window.label() == "launcher" {
                    // 拖到面板上时，把坐标交给界面：由它判断落点在哪个格子上
                    // （文件夹 = 移进去，空白 = 放进当前目录）。
                    let app = window.app_handle();
                    match drop {
                        tauri::DragDropEvent::Enter { position, .. }
                        | tauri::DragDropEvent::Over { position } => {

                            let _ = app.emit(
                                "launcher-drag-over",
                                serde_json::json!({ "x": position.x, "y": position.y }),
                            );
                        }
                        tauri::DragDropEvent::Drop { paths, position } => {
                            log::info!("launcher: drop event at {},{}", position.x, position.y);
                            let list: Vec<String> = paths
                                .iter()
                                .map(|path| path.to_string_lossy().to_string())
                                .collect();
                            let _ = app.emit(
                                "launcher-dropped",
                                serde_json::json!({
                                    "x": position.x,
                                    "y": position.y,
                                    "paths": list,
                                }),
                            );
                        }
                        tauri::DragDropEvent::Leave => {
                            log::info!("launcher: drag left");
                            if cursor_inside_launcher(app) {
                                DRAG_CANCELLED.store(true, Ordering::SeqCst);
                            }
                            let _ = app.emit_to("launcher", "launcher-drag-leave", ());
                        }
                        _ => {}
                    }
                    return;
                }

                return;
            }
            // 面板是「呼出即用」的：点到别处就收起来。
            // 网页面板算它的附属窗口，两者任何一个失焦都一起收。
            if matches!(window.label(), "launcher" | "web") {
                if let WindowEvent::Focused(false) = event {
                    // 刚显示的那 500ms、以及右键菜单开着的时候，都别收起。
                    let since = LAUNCHER_SHOWN_AT.load(Ordering::Relaxed);
                    let menu_open = LAUNCHER_MENU_OPEN.load(Ordering::Relaxed);
                    // 内嵌网页是同一进程的子窗口，抢焦点时不能当成「点到别处」。
                    let left = !hexbench_core::sys::foreground_is_current_process();
                    let age = now_millis().saturating_sub(since);
                    if left && !menu_open && age > 500 && shell_op_active() {
                        // 刚从菜单里发了一条系统命令（多半是压缩 / 复制），它自己的
                        // 进度窗口把前台拿走了：这不是「点走了」，面板留着。
                        log::info!(
                            "launcher: keep panel open (shell command running, label={})",
                            window.label()
                        );
                        hide_after_shell_op(window.app_handle().clone());
                    } else if left && !menu_open && age > 500 {
                        if hexbench_core::sys::mouse_button_down() {
                            // 从资源管理器往面板里拖文件时，鼠标一按下焦点就跑了。
                            // 立刻收起的话拖放目标会凭空消失——按住期间先留着，
                            // 等松开再看光标是不是还在面板里。
                            let app = window.app_handle().clone();
                            let shown = since;
                            std::thread::spawn(move || {
                                for _ in 0..40 {
                                    thread::sleep(Duration::from_millis(100));
                                    if !hexbench_core::sys::mouse_button_down() {
                                        break;
                                    }
                                }
                                thread::sleep(Duration::from_millis(150));
                                // 这段时间里面板又被呼出过一次：那是新的一轮，别误收。
                                if LAUNCHER_SHOWN_AT.load(Ordering::Relaxed) != shown {
                                    return;
                                }
                                if cursor_inside_launcher(&app)
                                    || hexbench_core::sys::foreground_is_current_process()
                                {
                                    return;
                                }
                                hide_launcher(&app, "focus-lost");
                            });
                        } else {
                            // 走统一的收起逻辑：面板和网页面板一起收。
                            hide_launcher(window.app_handle(), "focus-lost");
                        }
                    } else {
                        log::info!(
                            "launcher: focus lost ignored (label={}, left={left}, menu={menu_open}, age={age}ms)",
                            window.label()
                        );
                    }
                }
                return;
            }
            let WindowEvent::CloseRequested { api, .. } = event else {
                return;
            };
            // 便签窗和别的窗口不一样：它没有「藏起来下次再显示」的命运。
            // Alt+F4 / 系统关闭 = 取消钉住，配置里不能留下一扇打不开的窗。
            if window.label().starts_with(NOTE_LABEL_PREFIX) {
                // 退出程序时便签窗也会收到关闭请求，那是关程序，不是「取消钉住」。
                if QUITTING.load(Ordering::SeqCst) {
                    return;
                }
                api.prevent_close();
                if let Err(error) = notes::request_note_close(window.app_handle(), window.label()) {
                    log::warn!("note: close request failed: {error}");
                }
                return;
            }
            // Other windows (launcher, overlay, fences) keep the cheap hide/show toggle.
            if window.label() != "main" {
                api.prevent_close();
                let _ = window.hide();
                return;
            }
            settings_window::cancel_pending_show();
            // The app lives in the tray, so closing the window must not quit.
            // See below: it is hidden now and destroyed a little later.
            api.prevent_close();
            // Hide first so the click feels instant. The window itself (and its
            // renderer, ~40–50 MB) is torn down a moment later: destroying a
            // WebView2 can block the event loop for a noticeable moment, but
            // keeping it around forever wastes the memory the close was meant
            // to free. Rebuilding takes ~400 ms, so a quick reopen keeps the
            // warm window; the launcher WebView is never touched.
            let _ = window.hide();
            let generation = MAIN_SHOW_GEN.load(Ordering::SeqCst);
            let window = window.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_secs(5));
                // 回收和「打开主界面」共用一把锁：检查、销毁这段不许被 show 插进来，
                // 否则刚显示的窗口会被紧接着销毁（点了没反应）。
                let _lifecycle = lock_main_lifecycle();
                // Reopened meanwhile. The generation also covers a show that is
                // already on its way through the event loop.
                if window.is_visible().unwrap_or(false)
                    || MAIN_SHOW_GEN.load(Ordering::SeqCst) != generation
                {
                    log::info!("window: main kept (reopened before recycle)");
                    return;
                }
                let app = window.app_handle().clone();
                let started = Instant::now();
                let _ = window.destroy();
                log::info!(
                    "window: main destroyed after close in {} ms",
                    started.elapsed().as_millis()
                );
                // destroy() 返回和窗口从管理器里摘掉之间还有极短的一段。等在锁里
                // 摘干净，免得紧接着的「打开主界面」拿到一个已经没有窗口的壳。
                for _ in 0..100 {
                    if app.get_webview_window("main").is_none() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
            });
        })
        .build(context)
        .expect("error while building HexBench")
        .run(|_, event| match event {
            RunEvent::ExitRequested { api, .. } => {
                log::info!(
                    "quit: ExitRequested (quitting={})",
                    QUITTING.load(Ordering::SeqCst)
                );
                if !QUITTING.load(Ordering::SeqCst) {
                    api.prevent_exit();
                }
            }
            RunEvent::Exit => {
                // 原生窗口不属于 Tauri；退出前自己收干净，别留下一个常驻线程。
                native_shutdown();
                log::info!("quit: Exit");
            }
            _ => {}
        });
}
