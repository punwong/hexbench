//! A single per-pixel alpha surface. No caption, child WebView or binary window region.
mod paint;

use crate::{AppHandle, AppState, native_fences::ui_uses_dark_theme};
use hexbench_core::{model::Rect, sys};
use std::cell::{Cell, OnceCell};
use std::ptr::{null, null_mut};
use tauri::Manager;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::w;

// HWND and input state belong to Tauri's UI thread. No lock across window messages.
thread_local! {
    static ICON: OnceCell<Capsule> = const { OnceCell::new() };
}

const DRAG_TIMER: usize = 1;
const TASKBAR_TIMER: usize = 2;

fn clamp_position(bounds: Rect, (x, y): (i32, i32), width: i32, height: i32) -> (i32, i32) {
    (
        x.clamp(bounds.left, (bounds.right - width).max(bounds.left)),
        y.clamp(bounds.top, (bounds.bottom - height).max(bounds.top)),
    )
}

#[derive(Clone, Copy)]
struct Press {
    start: (i32, i32),
    origin: (i32, i32),
    moved: bool,
}

struct Capsule {
    hwnd: HWND,
    app: AppHandle,
    dark: Cell<bool>,
    hover: Cell<bool>,
    press: Cell<Option<Press>>,
}

pub(super) fn sync(app: &AppHandle) {
    let handle = app.clone();
    if let Err(e) = app.run_on_main_thread(move || {
        let settings = super::keyboard_settings(&handle);
        ICON.with(|slot| {
            if !settings.enabled || !settings.floating_icon {
                if let Some(icon) = slot.get() {
                    icon.cancel();
                    unsafe { KillTimer(icon.hwnd, TASKBAR_TIMER) };
                    icon.hover.set(false);
                    sys::hide_window(icon.hwnd as isize);
                }
                return;
            }
            if slot.get().is_none() {
                match Capsule::create(handle) {
                    Ok(icon) => {
                        let _ = slot.set(icon);
                    }
                    Err(error) => {
                        log::warn!("keyboard icon: create failed: {error}");
                        return;
                    }
                }
            }
            if let Some(icon) = slot.get() {
                icon.dark.set(ui_uses_dark_theme(&icon.app));
                if sys::window_visible(icon.hwnd as isize) {
                    icon.render();
                } else {
                    icon.show((settings.icon_x, settings.icon_y));
                }
            }
        });
    }) {
        log::warn!("keyboard icon: sync failed: {e}");
    }
}

impl Capsule {
    fn create(app: AppHandle) -> std::io::Result<Self> {
        // SAFETY: class name and callback live for the process. No borrowed state
        // is passed to Windows, including during synchronous creation messages.
        let hwnd = unsafe {
            let class = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                hInstance: GetModuleHandleW(null()),
                hCursor: LoadCursorW(null_mut(), IDC_HAND),
                lpszClassName: w!("HexBench.KeyboardCapsule"),
                ..Default::default()
            };
            RegisterClassW(&class);
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                class.lpszClassName,
                w!("HexBench 虚拟键盘"),
                WS_POPUP,
                0,
                0,
                96,
                36,
                null_mut(),
                null_mut(),
                class.hInstance,
                null(),
            )
        };
        if hwnd.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Self {
            hwnd,
            app,
            dark: Cell::new(false),
            hover: Cell::new(false),
            press: Cell::new(None),
        })
    }

    fn render(&self) {
        let dpi = unsafe { GetDpiForWindow(self.hwnd) };
        if let Err(error) = paint::draw(
            self.hwnd,
            dpi,
            self.dark.get(),
            self.hover.get(),
            self.press.get().is_some(),
        ) {
            log::warn!("keyboard icon: draw failed: {error}");
        }
    }

    fn rect(&self) -> RECT {
        let mut rect = RECT::default();
        unsafe { GetWindowRect(self.hwnd, &mut rect) };
        rect
    }

    fn move_to(&self, x: i32, y: i32) {
        unsafe {
            SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    fn show(&self, saved: (i32, i32)) {
        let restore =
            !matches!(saved, (-1, -1) | (0, 0)) && sys::point_on_monitor(saved.0, saved.1);
        let (x, y) = if restore {
            saved
        } else {
            sys::cursor_position()
        };
        // Move before reading DPI so a saved position on a secondary monitor uses its scale.
        self.move_to(x, y);
        self.render();
        if let Some(monitor) = sys::monitor_at(x, y) {
            let r = self.rect();
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            // Only the initial placement avoids the taskbar. An explicit user
            // position can use the whole monitor, including secondary taskbars.
            let (x, y) = if restore {
                clamp_position(monitor.rect, saved, w, h)
            } else {
                let work = monitor.work;
                clamp_position(work, (work.right - w - 12, work.bottom - h - 12), w, h)
            };
            self.move_to(x, y);
        }
        sys::show_window_no_activate(self.hwnd as isize);
        self.watch_taskbar();
    }

    // Explorer can reorder its own topmost window after a click or auto-show.
    // Only monitor the edge strip, never the entire desktop.
    fn watch_taskbar(&self) {
        unsafe { KillTimer(self.hwnd, TASKBAR_TIMER) };
        if !sys::window_visible(self.hwnd as isize) || self.press.get().is_some() {
            return;
        }
        let r = self.rect();
        let Some(m) = sys::monitor_at((r.left + r.right) / 2, (r.top + r.bottom) / 2) else {
            return;
        };
        // A fixed taskbar reserves its exact strip. Auto-hide can reserve
        // just a couple of pixels, so allow for the bar sliding into view.
        let margin =
            if m.rect.width() - m.work.width() <= 4 && m.rect.height() - m.work.height() <= 4 {
                2 * (r.bottom - r.top)
            } else {
                0
            };
        if r.left < m.work.left + margin
            || r.top < m.work.top + margin
            || r.right > m.work.right - margin
            || r.bottom > m.work.bottom - margin
        {
            unsafe { SetTimer(self.hwnd, TASKBAR_TIMER, 250, None) };
        }
    }

    fn check_taskbar(&self) {
        if !sys::window_visible(self.hwnd as isize) || self.press.get().is_some() {
            return;
        }
        let r = self.rect();
        let (x, y) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
        // Sample inside the opaque cross, including partial overlap. Leave
        // menus, notifications and other topmost applications alone.
        let points = [
            (x, y),
            (x, r.bottom - 1),
            (x, r.top),
            (r.left, y),
            (r.right - 1, y),
        ];
        if points.iter().any(|&(px, py)| {
            matches!(
                sys::top_class_at(px, py).as_deref(),
                Some("Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
            )
        }) {
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }

    fn cancel(&self) {
        unsafe {
            KillTimer(self.hwnd, DRAG_TIMER);
        }
        self.press.set(None);
    }

    fn start(&self) {
        let r = self.rect();
        self.press.set(Some(Press {
            start: sys::cursor_position(),
            origin: (r.left, r.top),
            moved: false,
        }));
        // Non-activating windows cannot rely on receiving mouse-up outside the
        // window. Poll the button only during a press.
        if unsafe { SetTimer(self.hwnd, DRAG_TIMER, 12, None) } == 0 {
            self.cancel();
            return;
        }
        self.render();
    }

    fn track(&self, released: bool) {
        let Some(mut press) = self.press.get() else {
            return;
        };
        let (x, y) = sys::cursor_position();
        let (dx, dy) = (x - press.start.0, y - press.start.1);
        if press.moved || dx.abs() + dy.abs() > 3 {
            press.moved = true;
            self.press.set(Some(press));
            let target = (press.origin.0 + dx, press.origin.1 + dy);
            let r = self.rect();
            if target != (r.left, r.top) {
                self.move_to(target.0, target.1);
            }
        }
        if !released && sys::left_button_down() {
            return;
        }
        self.cancel();
        self.render();
        self.watch_taskbar();
        let r = self.rect();
        if press.moved {
            let state = self.app.state::<AppState>();
            {
                let mut shared = state.shared.lock().unwrap_or_else(|p| p.into_inner());
                shared.config.keyboard.icon_x = r.left;
                shared.config.keyboard.icon_y = r.top;
            }
            if let Err(e) = state.persist_current() {
                log::warn!("keyboard icon: save failed: {e}");
            }
        } else {
            super::toggle_from(
                &self.app,
                Some((r.left, r.top, r.right - r.left, r.bottom - r.top)),
            );
        }
    }

    fn message(&self, msg: u32, wp: WPARAM) -> Option<LRESULT> {
        match msg {
            WM_MOUSEACTIVATE => return Some(MA_NOACTIVATE as LRESULT),
            WM_MOUSEMOVE if !self.hover.get() => {
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: self.hwnd,
                    ..Default::default()
                };
                if unsafe { TrackMouseEvent(&mut track) } != 0 {
                    self.hover.set(true);
                    self.render();
                }
            }
            WM_MOUSELEAVE => {
                self.hover.set(false);
                self.render();
            }
            WM_LBUTTONDOWN => self.start(),
            WM_LBUTTONUP => self.track(true),
            WM_TIMER if wp == DRAG_TIMER => self.track(false),
            WM_TIMER if wp == TASKBAR_TIMER => self.check_taskbar(),
            WM_CANCELMODE => {
                self.cancel();
                self.render();
                self.watch_taskbar();
            }
            WM_DPICHANGED => {
                self.render();
                self.watch_taskbar();
            }
            WM_DISPLAYCHANGE => {
                self.watch_taskbar();
                return None;
            }
            WM_SETTINGCHANGE | WM_THEMECHANGED => {
                self.watch_taskbar();
                let dark = ui_uses_dark_theme(&self.app);
                if self.dark.replace(dark) != dark {
                    self.render();
                }
            }
            WM_CLOSE => {} // Lifetime follows the tray application.
            _ => return None,
        }
        Some(0)
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let result = ICON.try_with(|slot| {
        slot.get()
            .filter(|icon| icon.hwnd == hwnd)
            .and_then(|icon| icon.message(msg, wp))
    });
    match result {
        Ok(Some(value)) => value,
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}
