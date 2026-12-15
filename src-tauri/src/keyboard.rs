use super::launcher_window::now_millis;
use super::*;

// ---------------------------------------------------------------- 虚拟键盘

const KEYBOARD_LABEL: &str = "keyboard";
const KEYBOARD_ICON_LABEL: &str = "keyboard-icon";
/// 键盘窗口的逻辑尺寸；右下角留一行给关闭按钮。
const KEYBOARD_SIZE: (f64, f64) = (980.0, 340.0);
// 系统对窗口有最小宽度（约 136 逻辑像素），小方块的图标会被拉宽成一条，
// 所以干脆做成 136×44 的胶囊按钮。
const KEYBOARD_ICON_SIZE: (f64, f64) = (136.0, 44.0);
/// 胶囊真正可见的尺寸（窗口开 136 宽是系统下限，多出来的用窗口区域裁掉）。
const KEYBOARD_ICON_CHIP: (f64, f64) = (96.0, 36.0);

fn keyboard_settings(app: &AppHandle) -> hexbench_core::config::KeyboardSettings {
    let state = app.state::<AppState>();
    let shared = state
        .shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    shared.config.keyboard.clone()
}

fn build_keyboard_window(app: &AppHandle) -> Option<tauri::WebviewWindow> {
    // 关掉重开时 label 可能还挂在旧 WebView 上：不先清掉，重建会报「已存在」。
    if let Some(stale) = app.get_webview(KEYBOARD_LABEL) {
        let _ = stale.close();
    }
    let built = WebviewWindowBuilder::new(app, KEYBOARD_LABEL, WebviewUrl::App("keyboard.html".into()))
        .title("HexBench 虚拟键盘")
        .additional_browser_args(WEBVIEW_ARGS)
        .inner_size(KEYBOARD_SIZE.0, KEYBOARD_SIZE.1)
        .decorations(false)
        .resizable(false)
        .zoom_hotkeys_enabled(false)
        .transparent(false)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .visible(false)
        .build()
        .map_err(|error| log::warn!("keyboard: build failed: {error}"))
        .ok();
    if let Some(window) = &built {
        if let Ok(hwnd) = window.hwnd() {
            hexbench_core::sys::round_window_corners(hwnd.0 as isize);
        }
    }
    built
}

/// 把键盘摆到光标旁边（和快捷面板一样「贴着鼠标出现」），并且
/// 「出现时不抢焦点」——点了键要送到用户原来那个窗口里，抢走焦点就全废了。
fn reveal_keyboard(app: &AppHandle, window: &tauri::WebviewWindow) {
    reveal_keyboard_from(app, window, None);
}

/// `anchor` 是胶囊的矩形：给了就让键盘在它正上方展开（中心对中心），
/// 没给就贴着鼠标出现。
fn reveal_keyboard_from(
    app: &AppHandle,
    window: &tauri::WebviewWindow,
    anchor: Option<(i32, i32, i32, i32)>,
) {
    let (cursor_x, cursor_y) = anchor
        .map(|(x, y, w, h)| (x + w / 2, y + h / 2))
        .unwrap_or_else(hexbench_core::sys::cursor_position);
    let scale = scale_at_cursor(app);
    let area = hexbench_core::sys::work_area_at(cursor_x, cursor_y);
    // 尺寸按光标所在屏的工作区算：宽度占六成半，高度取宽度的 0.37 左右，
    // 同时不超过工作区的五成半——太大挡屏幕，太小按键又看不清。
    let (width, height) = match area {
        Some((left, top, right, bottom)) => {
            let work_w = right - left;
            let work_h = bottom - top;
            // 宽度按设置里的百分比，高度由宽度推出来——宽高比固定，只有一个滑条。
            let percent = keyboard_settings(app).size_percent.clamp(30, 100) as i32;
            let width = (work_w * percent / 100).max(620).min((work_w - 40).max(1));
            // 键宽 k 由宽度反推（主键区宽度扣掉两侧间隙正好是 15 个键），
            // 高度按 6 行 + 顶部按钮行和留白算，最后一行不会被裁掉。
            let key = ((width - 130) as f64 / 19.0).max(24.0);
            let height = (6.0 * key + 84.0).round() as i32;
            let height = height.max(280).min((work_h * 60 / 100).max(1));
            (width, height)
        }
        None => (
            (KEYBOARD_SIZE.0 * scale).round() as i32,
            (KEYBOARD_SIZE.1 * scale).round() as i32,
        ),
    };
    let _ = window.set_size(tauri::PhysicalSize::new(width as u32, height as u32));
    let (mut x, mut y) = match anchor {
        Some((ax, ay, aw, _ah)) => (ax + aw / 2 - width / 2, ay - height - 8),
        None => (cursor_x - width / 2, cursor_y - height / 2),
    };
    if let Some((left, top, right, bottom)) = area {
        x = x.clamp(left, (right - width).max(left));
        y = y.clamp(top, (bottom - height).max(top));
    }
    let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
    // 显示前记住当前焦点：键盘绝不能把用户正在打字的窗口切走，
    // 否则 SendInput 的键会全打在键盘自己身上。
    let previous = hexbench_core::sys::foreground_window();
    match window.hwnd() {
        Ok(hwnd) => {
            let raw = hwnd.0 as isize;
            hexbench_core::sys::set_no_activate(raw, true);
            // 只走 Win32 的 SW_SHOWNOACTIVATE：Tauri 的 show() 会激活窗口、
            // 把焦点从目标窗口抢走。
            hexbench_core::sys::show_window_no_activate(raw);
            if hexbench_core::sys::foreground_window() == raw && previous != 0 && previous != raw {
                hexbench_core::sys::force_foreground(previous);
            }
        }
        Err(error) => log::warn!("keyboard: no hwnd: {error}"),
    }
    // 每次呼出都让页面重新读一遍配置：设置里刚录好的组合键方案，
    // 键盘窗口是常驻的，不重新读就还是旧的按钮列表。
    let _ = window.emit("keyboard-shown", ());
    log::info!("keyboard: shown");
}

/// 键盘窗口现在是不是真的看得见。
///
/// 不能问 Tauri：键盘是用 Win32 的 SW_SHOWNOACTIVATE 显示、SW_HIDE 收起的，
/// tao 自己的可见性缓存不跟着变，问它会一直说「隐藏着」，于是快捷键永远
/// 只会「再显示一次」、收起按钮也收不掉。
fn keyboard_visible(window: &tauri::WebviewWindow) -> bool {
    window
        .hwnd()
        .map(|hwnd| hexbench_core::sys::window_visible(hwnd.0 as isize))
        .unwrap_or(false)
}

pub(super) fn is_visible(app: &AppHandle) -> bool {
    app.get_webview_window(KEYBOARD_LABEL)
        .as_ref()
        .is_some_and(keyboard_visible)
}

fn hide_keyboard_window(window: &tauri::WebviewWindow) {
    let _ = window.emit("keyboard-hidden", ());
    // 显示走 SW_SHOWNOACTIVATE，tao 不知道键盘已显示。隐藏走同一套原生 API。
    if let Ok(hwnd) = window.hwnd() {
        hexbench_core::sys::hide_window(hwnd.0 as isize);
    } else {
        let _ = window.hide();
    }
    if keyboard_visible(window) {
        let _ = window.hide();
        if keyboard_visible(window) {
            log::warn!("keyboard: still visible after SW_HIDE and hide()");
            return;
        }
    }
    log::info!("keyboard: hidden");
}

pub(super) fn toggle_keyboard(app: &AppHandle) {
    if !keyboard_settings(app).enabled {
        return;
    }
    if let Some(window) = app.get_webview_window(KEYBOARD_LABEL) {
        // 胶囊是常驻入口，热键只切键盘本身。
        if keyboard_visible(&window) {
            hide_keyboard_window(&window);
            return;
        }
        reveal_keyboard(app, &window);
        return;
    }
    // 建 WebView 会重入事件循环：放到工作线程，建好再显示。
    let handle = app.clone();
    thread::spawn(move || {
        if let Some(window) = build_keyboard_window(&handle) {
            if keyboard_settings(&handle).enabled {
                reveal_keyboard(&handle, &window);
            }
        }
    });
}

/// 悬浮图标：一个 44×44 的小窗，点一下呼出键盘，拖着可以换位置。
fn build_keyboard_icon(app: &AppHandle) -> Option<tauri::WebviewWindow> {
    if let Some(stale) = app.get_webview(KEYBOARD_ICON_LABEL) {
        let _ = stale.close();
    }
    // 开发模式下带上时间戳：WebView2 会缓存页面，改完 CSS 重启还可能看到旧的。
    let url = if cfg!(debug_assertions) {
        WebviewUrl::App(
            format!(
                "keyboard-icon.html?t={}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|value| value.as_millis())
                    .unwrap_or(0)
            )
            .into(),
        )
    } else {
        WebviewUrl::App("keyboard-icon.html".into())
    };
    WebviewWindowBuilder::new(app, KEYBOARD_ICON_LABEL, url)
        // 标题留空：悬停时系统会拿窗口标题当提示弹出来，圆钮旁边就会多一块。
        .title("")
        // 网页底色必须是全透明：不然窗口区域那 44×44 会被 WebView2 的默认底色
        // 填成一块灰白方块，圆钮旁边就像多垫了一块。
        .background_color(tauri::window::Color(0, 0, 0, 0))
        .additional_browser_args(WEBVIEW_ARGS)
        .inner_size(KEYBOARD_ICON_SIZE.0, KEYBOARD_ICON_SIZE.1)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .resizable(false)
        .zoom_hotkeys_enabled(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .visible(false)
        .build()
        .map_err(|error| log::warn!("keyboard icon: build failed: {error}"))
        .ok()
        .inspect(|window| {
            if let Ok(hwnd) = window.hwnd() {
                let scale = window.scale_factor().unwrap_or(1.0);
                hexbench_core::sys::set_window_round_region(
                    hwnd.0 as isize,
                    (KEYBOARD_ICON_CHIP.0 * scale).round() as i32,
                    (KEYBOARD_ICON_CHIP.1 * scale).round() as i32,
                );
            }
        })
}

/// 图标的位置：配置里记过就用它（夹回工作区），否则放在光标所在屏的右下角。
fn position_keyboard_icon(app: &AppHandle, window: &tauri::WebviewWindow) {
    let settings = keyboard_settings(app);
    if !settings.enabled || !settings.floating_icon {
        return;
    }
    let saved = (settings.icon_x, settings.icon_y);
    let restore =
        !matches!(saved, (-1, -1) | (0, 0)) && hexbench_core::sys::point_on_monitor(saved.0, saved.1);
    let (x, y) = if restore {
        saved
    } else {
        hexbench_core::sys::cursor_position()
    };
    let scale = app
        .monitor_from_point(x as f64, y as f64)
        .ok()
        .flatten()
        .map(|m| m.scale_factor())
        .unwrap_or(1.0);
    let width = (KEYBOARD_ICON_SIZE.0 * scale).round() as i32;
    let height = (KEYBOARD_ICON_SIZE.1 * scale).round() as i32;
    if let Some((left, top, right, bottom)) = hexbench_core::sys::work_area_at(x, y) {
        let x = if restore { x } else { right - width - 12 };
        let y = if restore { y } else { bottom - height - 12 };
        let _ = window.set_position(PhysicalPosition::new(
            x.clamp(left, (right - width).max(left)),
            y.clamp(top, (bottom - height).max(top)),
        ));
        let _ = window.set_size(PhysicalSize::new(width as u32, height as u32));
    }
    if let Ok(hwnd) = window.hwnd() {
        let raw = hwnd.0 as isize;
        hexbench_core::sys::set_window_round_region(
            raw,
            (KEYBOARD_ICON_CHIP.0 * scale).round() as i32,
            (KEYBOARD_ICON_CHIP.1 * scale).round() as i32,
        );
        hexbench_core::sys::set_no_activate(raw, true);
        hexbench_core::sys::show_window_no_activate(raw);
    }
}

fn show_keyboard_icon(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(KEYBOARD_ICON_LABEL) {
        position_keyboard_icon(app, &window);
        return;
    }
    static BUILDING: AtomicBool = AtomicBool::new(false);
    if BUILDING.swap(true, Ordering::AcqRel) {
        return;
    }
    let handle = app.clone();
    thread::spawn(move || {
        let window = build_keyboard_icon(&handle);
        BUILDING.store(false, Ordering::Release);
        if let Some(window) = window {
            position_keyboard_icon(&handle, &window);
        }
    });
}

fn hide_keyboard_icon(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(KEYBOARD_ICON_LABEL) {
        let _ = window.hide();
        if keyboard_visible(&window) {
            if let Ok(hwnd) = window.hwnd() {
                hexbench_core::sys::hide_window(hwnd.0 as isize);
            }
        }
    }
}

/// 启动时按配置决定要不要摆出悬浮图标。
pub(super) fn restore_keyboard_icon(app: &AppHandle) {
    // 关闭主开关时收起所有窗口，保留用户的胶囊偏好。
    let settings = keyboard_settings(app);
    if !settings.enabled {
        if let Some(window) = app.get_webview_window(KEYBOARD_LABEL) {
            hide_keyboard_window(&window);
        }
    }
    if settings.enabled && settings.floating_icon {
        show_keyboard_icon(app);
    } else {
        hide_keyboard_icon(app);
    }
}

#[tauri::command]
pub(super) fn keyboard_toggle(app: AppHandle, visible: Option<bool>) {
    // A hotkey may have changed visibility since the settings page last polled.
    if visible != Some(is_visible(&app)) {
        toggle_keyboard(&app);
    }
}

/// 「关闭」按钮 / Esc：真正关掉键盘；胶囊常驻，点它再展开。
#[tauri::command]
pub(super) fn keyboard_hide(app: AppHandle) {
    // 只关键盘；胶囊常驻，位置就停在键盘收起的地方。
    if let Some(window) = app.get_webview_window(KEYBOARD_LABEL) {
        hide_keyboard_window(&window);
    }
}

/// 虚拟键盘上的一个键：按下修饰键、敲一下、松开。
#[tauri::command]
pub(super) fn keyboard_send(vk: u16, modifiers: Vec<u16>) -> Result<(), String> {
    if hexbench_core::sys::send_key_with_modifiers(vk, &modifiers) {
        Ok(())
    } else {
        Err("按键没有送出去".to_string())
    }
}

/// 三个锁定键的状态：NumLock、CapsLock、ScrollLock。
#[tauri::command]
pub(super) fn keyboard_lock_state() -> (bool, bool, bool) {
    hexbench_core::sys::lock_state()
}

/// 发送一条组合键方案：按顺序把每一步「修饰键 + 键」发出去，中间留一点间隔，
/// 远程端才来得及按顺序处理（一口气发完有时会粘在一起）。
#[tauri::command(async)]
pub(super) fn keyboard_send_macro(steps: Vec<hexbench_core::config::KeyboardStep>) -> Result<(), String> {
    if steps.is_empty() {
        return Err("这条方案里还没有按键".to_string());
    }
    thread::spawn(move || {
        for step in steps {
            if !hexbench_core::sys::send_key_with_modifiers(step.vk, &step.modifiers) {
                log::warn!("keyboard: macro step 0x{:02x} failed", step.vk);
                return;
            }
            thread::sleep(Duration::from_millis(60));
        }
    });
    Ok(())
}

/// 悬浮图标被点了：键盘从胶囊正上方展开，图标自己先收掉。
#[tauri::command]
pub(super) fn keyboard_icon_click(app: AppHandle) {
    let settings = keyboard_settings(&app);
    if !settings.enabled || !settings.floating_icon {
        return;
    }
    // 先量一下胶囊的位置：展开时键盘要「从胶囊往上长」，中心对中心。
    let anchor = app.get_webview_window(KEYBOARD_ICON_LABEL).and_then(|icon| {
        let position = icon.outer_position().ok()?;
        let size = icon.inner_size().ok()?;
        Some((position.x, position.y, size.width as i32, size.height as i32))
    });
    // 胶囊常驻：键盘开着就收起，关着就展开。
    if let Some(window) = app.get_webview_window(KEYBOARD_LABEL) {
        if keyboard_visible(&window) {
            hide_keyboard_window(&window);
            return;
        }
        reveal_keyboard_from(&app, &window, anchor);
        return;
    }
    let handle = app.clone();
    thread::spawn(move || {
        if let Some(window) = build_keyboard_window(&handle) {
            if keyboard_settings(&handle).enabled {
                reveal_keyboard_from(&handle, &window, anchor);
            }
        }
    });
}

/// 胶囊被按住拖动：跟着光标挪窗口，松手存位置。返回是否真的移动过
/// （没动就是一次点击，前端再去展开键盘）。
#[tauri::command(async)]
pub(super) fn keyboard_icon_drag(app: AppHandle) -> Result<bool, String> {
    let Some(window) = app.get_webview_window(KEYBOARD_ICON_LABEL) else {
        return Ok(false);
    };
    let start = hexbench_core::sys::cursor_position();
    let origin = window.outer_position().map_err(|error| error.to_string())?;
    let mut moved = false;
    while hexbench_core::sys::left_button_down() {
        let (x, y) = hexbench_core::sys::cursor_position();
        let dx = x - start.0;
        let dy = y - start.1;
        if !moved && dx.abs() + dy.abs() > 3 {
            moved = true;
        }
        if moved {
            let _ = window.set_position(tauri::PhysicalPosition::new(origin.x + dx, origin.y + dy));
        }
        thread::sleep(Duration::from_millis(12));
    }
    if moved {
        if let Ok(position) = window.outer_position() {
            let state = app.state::<AppState>();
            {
                let mut shared = state
                    .shared
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                shared.config.keyboard.icon_x = position.x;
                shared.config.keyboard.icon_y = position.y;
            }
            if let Err(error) = state.persist_current() {
                log::warn!("keyboard icon: save failed: {error}");
            }
        }
    }
    Ok(moved)
}

#[tauri::command(async)]
pub(super) fn keyboard_append_macro(
    steps: Vec<config::KeyboardStep>,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<Vec<config::KeyboardMacro>, String> {
    if steps.is_empty() {
        return Err("请先录制组合键".into());
    }
    let (_, after) = state.update_settings(|live| {
        let mut next = live.clone();
        let macros = &mut next.keyboard.macros;
        macros.push(config::KeyboardMacro {
            id: format!("macro-{}-{}", now_millis(), macros.len()),
            name: format!("方案 {}", macros.len() + 1),
            steps,
        });
        Ok(next)
    })?;
    let _ = app.emit("config-changed", ());
    Ok(after.keyboard.macros)
}
