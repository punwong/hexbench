//! Direct2D + DirectComposition 的 Windows 实现。
//!
//! 一条长期存活的渲染线程：创建 GPU 设备、注册窗口类、跑自己的消息循环。
//! `NativeFences` 从任意线程投递命令；窗口过程、绘制、图标解码都在这条线程上，
//! 所以 D2D 的单线程工厂和 DComp 的 surface 不需要加锁。
//!
//! 三个原型踩过的坑照抄（见 proto/fence-native/README.md）：
//! 1. `BeginDraw` 返回图层在图集里的像素偏移，绘制前要按 `offset / dpi` 平移；
//! 2. 每帧都要从返回的 DXGI surface 新建 `TARGET | CANNOT_DRAW` 的 D2D 位图；
//! 3. 窗口首次 Show 之后要补一帧（这里用 80 ms 的 `SetTimer`）。

#![allow(non_snake_case)]

use std::cell::Cell;
use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::os::windows::ffi::OsStrExt;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use windows::Win32::Foundation::{
    COLORREF, GENERIC_READ, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_CAP_STYLE_ROUND, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_INTERPOLATION_MODE_LINEAR,
    D2D1_LINE_JOIN_ROUND, D2D1_QUADRATIC_BEZIER_SEGMENT, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES1,
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1Brush, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1, ID2D1Image,
    ID2D1PathGeometry, ID2D1SolidColorBrush, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionSurface, IDCompositionTarget,
    IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_EMERGENCY_BREAK,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGISurface};
use windows::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET, DEFAULT_PITCH,
    DeleteObject, FF_DONTCARE, FW_NORMAL, FillRect, HBRUSH, HDC, HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS,
    ScreenToClient, SetBkColor, SetTextColor, ValidateRect,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory, WICBitmapDitherTypeNone,
    WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_DELETE, VK_ESCAPE,
    VK_F2, VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, Interface, PCWSTR, Result, w};
use windows_numerics::{Matrix3x2, Vector2};

use hexbench_core::config::GestureSettings;
use hexbench_core::drop_target::{self, DropEvent};

use crate::{Bench, Crumb, Event, EventSink, Frame, Item};

// ---------- 和 fence.html / fence.tsx 同一套排版尺寸（逻辑像素，100% 缩放） ----------

const HEADER_H: f32 = 40.0;
/// 进了子目录后，标题条左边的「‹ 返回」热区宽度。
const BACK_W: f32 = 28.0;
/// 面包屑从标题的位置开始。
const NAV_START: f32 = 30.0;
const RADIUS: f32 = 8.0;
const TILE_RADIUS: f32 = 9.0;
const CELL_W: f32 = 86.0;
const CELL_H: f32 = 88.0;
const CELL_GAP: f32 = 12.0;
const CELL_PAD: f32 = 10.0;
const ICON_BASE: f32 = 32.0;
const NAME_TOP_PAD: f32 = 7.0;
/// 列表视图：一行的高度、图标大小、行与行之间留的缝。
const LIST_ROW_H: f32 = 28.0;
const LIST_ICON: f32 = 18.0;
const LIST_GAP: f32 = 2.0;

/// 渲染线程收到新命令。
const WM_FENCE_WAKE: u32 = WM_APP + 1;
/// 左键松手后弹标题菜单（不在按钮按着的时候弹）。
const WM_FENCE_MENU: u32 = WM_APP + 2;
/// 拖放回调（OLE 线程）通知渲染线程更新落点高亮。
const WM_FENCE_DRAG: u32 = WM_APP + 3;
/// 滚轮钩子把「滚了几格」投递给窗口过程，绘制在那边做（钩子里不能画）。
const WM_FENCE_WHEEL: u32 = WM_APP + 4;

/// OLE 的落点效果：按住 Ctrl 是复制，否则移动（和资源管理器一致）。
const DROPEFFECT_COPY: u32 = 1;
const DROPEFFECT_MOVE: u32 = 2;
const MK_CONTROL: u32 = 0x0008;
/// 右键还按着（WM_MOUSEMOVE 的 wParam）。
const MK_RBUTTON: usize = 0x0002;
/// 左键还按着。
const MK_LBUTTON: usize = 0x0001;
/// Shift 按着（连选）。
const MK_SHIFT: usize = 0x0004;
/// Show 之后补一帧的定时器（坑 3）。
const TIMER_FIRST_FRAME: usize = 1;
/// 右键手势：移动超过这个距离才判方向（和网页版一致）。
const GESTURE_START: f32 = 8.0;
/// `windows` 把它生成在 `Win32_UI_Controls` 里，为一个常量再开一个 feature 不值得。
const WM_MOUSELEAVE: u32 = 0x02A3;
/// 条目上按住左键移动超过这个距离（物理像素）才发起文件拖拽，免得单击变拖拽。
const FILE_DRAG_START: i32 = 4;

thread_local! {
    static ENGINE: Cell<*mut Engine> = const { Cell::new(std::ptr::null_mut()) };
}

// ---------- 对外的宿主 ----------

enum Cmd {
    Sync(Vec<Frame>),
    Upsert(Frame),
    Icons {
        id: String,
        generation: u64,
        icons: Vec<(String, Option<std::path::PathBuf>)>,
    },
    Bench {
        id: String,
        frames: usize,
        reply: Sender<Option<Bench>>,
    },
    /// 自动化验证用：按 OLE 拖放回调的口径算一次落点，不碰任何文件。
    DropTarget {
        id: String,
        x: f32,
        y: f32,
        reply: Sender<Option<String>>,
    },
    /// 设置页改了右键手势：格子一直开着，不重开就要立刻生效。
    Gestures(GestureSettings),
    /// 在这个格子里弹一条提示（拖入失败、整理结果这类）。
    Toast {
        id: String,
        text: String,
    },
    Shutdown,
}

pub struct NativeFences {
    tx: Sender<Cmd>,
    /// 渲染线程上那个隐藏窗口的句柄（用来叫醒它）。
    wake: isize,
    hwnds: Arc<Mutex<HashMap<String, isize>>>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for NativeFences {
    fn drop(&mut self) {
        // 显式 shutdown 之外（比如线程 panic 后主机被丢弃），也别把渲染线程
        // 留在后台。重复调用是安全的：通道已关、join 已空。
        self.shutdown();
    }
}

impl NativeFences {
    pub fn start(sink: EventSink) -> std::result::Result<Arc<Self>, String> {
        let (tx, rx) = channel::<Cmd>();
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(0);
        let hwnds = Arc::new(Mutex::new(HashMap::new()));
        let thread_hwnds = Arc::clone(&hwnds);
        let join = thread::Builder::new()
            .name("hexbench-native-fence".to_string())
            .spawn(move || render_thread(rx, sink, thread_hwnds, ready_tx))
            .map_err(|error| error.to_string())?;
        let wake = match ready_rx.recv_timeout(std::time::Duration::from_secs(10)) {
            Ok(Ok(wake)) => wake,
            Ok(Err(error)) => {
                let _ = join.join();
                return Err(error);
            }
            Err(_) => {
                // 零容量握手：迟到的渲染线程无法进入消息循环。不要在这里无限 join。
                drop(ready_rx);
                return Err("原生渲染线程启动超时".to_string());
            }
        };
        Ok(Arc::new(Self {
            tx,
            wake,
            hwnds,
            join: Mutex::new(Some(join)),
        }))
    }

    fn post(&self, cmd: Cmd) {
        if self.tx.send(cmd).is_ok() && self.wake != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(self.wake as *mut _)),
                    WM_FENCE_WAKE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }

    /// 和配置对一遍：建 / 更新 / 删。一次调用里完成，避免中间状态。
    pub fn sync(&self, frames: Vec<Frame>) {
        self.post(Cmd::Sync(frames));
    }

    pub fn upsert(&self, frame: Frame) {
        self.post(Cmd::Upsert(frame));
    }

    pub fn set_icons(&self, id: &str, generation: u64, icons: Vec<(String, Option<std::path::PathBuf>)>) {
        self.post(Cmd::Icons {
            id: id.to_string(),
            generation,
            icons,
        });
    }

    pub fn bench(&self, id: &str, frames: usize) -> Option<Bench> {
        let (reply, answer) = channel();
        self.post(Cmd::Bench {
            id: id.to_string(),
            frames,
            reply,
        });
        answer
            .recv_timeout(std::time::Duration::from_secs(30))
            .ok()
            .flatten()
    }

    /// 调试用：和 OLE 回调一样算一次落点（只读）。`x` / `y` 是客户区物理像素。
    /// 滚动之后这里返回的应该是屏幕上真正那一格的文件夹——回归测试就靠它。
    pub fn drop_target(&self, id: &str, x: f32, y: f32) -> Option<String> {
        let (reply, answer) = channel();
        self.post(Cmd::DropTarget {
            id: id.to_string(),
            x,
            y,
            reply,
        });
        answer
            .recv_timeout(std::time::Duration::from_secs(2))
            .ok()
            .flatten()
    }

    /// 面板和格子共用的手势设置；设置页改完直接推过来。
    pub fn set_gestures(&self, gestures: GestureSettings) {
        self.post(Cmd::Gestures(gestures));
    }

    /// 在格子底部弹一条短提示，几秒后自己消失（网页版的 toast）。
    pub fn toast(&self, id: &str, text: &str) {
        self.post(Cmd::Toast {
            id: id.to_string(),
            text: text.to_string(),
        });
    }

    pub fn hwnds(&self) -> Vec<isize> {
        self.hwnds
            .lock()
            .map(|map| map.values().copied().collect())
            .unwrap_or_default()
    }

    /// 格子 id → 原生窗口句柄：吸附要拿其他格子的实际位置。
    pub fn hwnd_map(&self) -> Vec<(String, isize)> {
        self.hwnds
            .lock()
            .map(|map| map.iter().map(|(id, hwnd)| (id.clone(), *hwnd)).collect())
            .unwrap_or_default()
    }

    pub fn shutdown(&self) {
        let _ = self.tx.send(Cmd::Shutdown);
        if self.wake != 0 {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(self.wake as *mut _)),
                    WM_FENCE_WAKE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
        if let Ok(mut slot) = self.join.lock() {
            if let Some(join) = slot.take() {
                let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
                while !join.is_finished() && std::time::Instant::now() < until {
                    thread::sleep(std::time::Duration::from_millis(10));
                }
                if join.is_finished() {
                    let _ = join.join();
                } else {
                    log::warn!("native fence: 退出等待超时，停止阻塞应用退出");
                }
            }
        }
        if let Ok(mut map) = self.hwnds.lock() {
            map.clear();
        }
    }
}

// ---------- 渲染线程 ----------

struct Engine {
    gpu: Gpu,
    windows: Vec<WindowEntry>,
    sink: EventSink,
    /// 全局滚轮钩子：格子是 NOACTIVATE 窗口，永远拿不到焦点。
    /// 系统「悬停时滚动非活动窗口」关掉时（MouseWheelRouting=2），
    /// 滚轮会被前台窗口吃掉，只能在这里按光标位置转发。
    hook: HHOOK,
    /// 右键手势设置（和快捷面板共用一份）。
    gestures: GestureSettings,
}

struct WindowEntry {
    id: String,
    hwnd: HWND,
    ptr: *mut FenceWindow,
}

fn render_thread(
    rx: std::sync::mpsc::Receiver<Cmd>,
    sink: EventSink,
    hwnds: Arc<Mutex<HashMap<String, isize>>>,
    ready: std::sync::mpsc::SyncSender<std::result::Result<isize, String>>,
) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        // Tauri 自己已经设过；重复设置会返回错误，忽略即可。
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    // 窗口的拖放目标登记在这条线程上，OLE 必须在这条线程初始化。
    hexbench_core::sys::init_ole();
    let gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(error) => {
            let _ = ready.send(Err(format!("图形设备初始化失败：{error}")));
            return;
        }
    };
    if let Err(error) = register_classes() {
        let _ = ready.send(Err(format!("窗口类注册失败：{error}")));
        return;
    }
    let instance = gpu.instance;
    let engine = Box::into_raw(Box::new(Engine {
        gpu,
        windows: Vec::new(),
        sink,
        hook: HHOOK(std::ptr::null_mut()),
        gestures: GestureSettings::default(),
    }));
    let hook =
        unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), Some(instance), 0) }.unwrap_or_default();
    if hook.0.is_null() {
        log::warn!("native fence: 滚轮钩子安装失败，非活动窗口的滚轮可能不可用");
    }
    unsafe {
        (*engine).hook = hook;
    }
    ENGINE.with(|cell| cell.set(engine));
    // 唤醒用的隐藏窗口：之前用的是 PostThreadMessageW 的线程消息，可它会被
    // TrackPopupMenu / DoDragDrop / MessageBox 这些模态循环取走——那些循环
    // DispatchMessage 一条无窗口消息等于扔掉，排队的命令只能等下一次唤醒，
    // 关窗时 join 还可能永远等下去。窗口消息会被正常派发，模态循环也一样。
    let wake = match unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("HexBenchNativeFenceWake"),
            w!(""),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(instance),
            None,
        )
    } {
        Ok(hwnd) => hwnd,
        Err(error) => {
            unsafe {
                if !hook.0.is_null() {
                    let _ = UnhookWindowsHookEx(hook);
                }
                ENGINE.with(|cell| cell.set(std::ptr::null_mut()));
                drop(Box::from_raw(engine));
                CoUninitialize();
            }
            let _ = ready.send(Err(format!("唤醒窗口创建失败：{error}")));
            return;
        }
    };
    let started = ready.send(Ok(wake.0 as isize)).is_ok();
    log::info!("native fence: 渲染线程就绪（D3D11 + D2D + DComp + DWrite + WIC）");

    let mut msg = MSG::default();
    unsafe {
        while started && GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if msg.message == WM_FENCE_WAKE && msg.hwnd == wake {
                while let Ok(cmd) = rx.try_recv() {
                    let quit = handle_cmd(&mut *engine, cmd, &hwnds);
                    if quit {
                        PostQuitMessage(0);
                        break;
                    }
                }
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = DestroyWindow(wake);
        // 万一 WM_QUIT 是别处来的，也要把窗口收干净。
        destroy_all(&mut *engine);
        if !(*engine).hook.0.is_null() {
            let _ = UnhookWindowsHookEx((*engine).hook);
        }
        ENGINE.with(|cell| cell.set(std::ptr::null_mut()));
        drop(Box::from_raw(engine));
        CoUninitialize();
    }
    log::info!("native fence: 渲染线程退出");
}

fn handle_cmd(engine: &mut Engine, cmd: Cmd, hwnds: &Mutex<HashMap<String, isize>>) -> bool {
    match cmd {
        Cmd::Sync(frames) => {
            let wanted: std::collections::HashSet<String> =
                frames.iter().map(|frame| frame.id.clone()).collect();
            let stale: Vec<HWND> = engine
                .windows
                .iter()
                .filter(|entry| !wanted.contains(&entry.id))
                .map(|entry| entry.hwnd)
                .collect();
            for hwnd in stale {
                drop_target::detach(hwnd.0 as isize);
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            }
            for frame in frames {
                if let Err(error) = upsert(engine, frame) {
                    log::warn!("native fence: 建窗失败: {error}");
                }
            }
            publish_hwnds(engine, hwnds);
        }
        Cmd::Upsert(frame) => {
            if let Err(error) = upsert(engine, frame) {
                log::warn!("native fence: 更新失败: {error}");
            }
            publish_hwnds(engine, hwnds);
        }
        Cmd::Icons {
            id,
            generation,
            icons,
        } => {
            let Some(entry) = engine.windows.iter().find(|entry| entry.id == id) else {
                return false;
            };
            let fence = unsafe { &mut *entry.ptr };
            if fence.generation != generation {
                return false;
            }
            for (path, file) in icons {
                let Some(item) = fence.items.iter_mut().find(|item| item.path == path) else {
                    continue;
                };
                item.tried = true;
                if let Some(file) = file {
                    if let Some(bitmap) = load_icon(&engine.gpu, &fence.dc, &file) {
                        item.icon = Some(bitmap);
                    }
                }
            }
            if let Err(error) = fence.render(&engine.gpu) {
                log::warn!("native fence: 图标后重绘失败: {error}");
            }
        }
        Cmd::Bench { id, frames, reply } => {
            let result = engine
                .windows
                .iter()
                .find(|entry| entry.id == id)
                .and_then(|entry| {
                    let fence = unsafe { &mut *entry.ptr };
                    bench(engine, fence, frames)
                });
            let _ = reply.send(result);
        }
        Cmd::DropTarget { id, x, y, reply } => {
            let result = engine
                .windows
                .iter()
                .find(|entry| entry.id == id)
                .and_then(|entry| {
                    let fence = unsafe { &*entry.ptr };
                    let snapshot = fence.drop.lock().ok()?;
                    snapshot.destination(x, y)
                });
            let _ = reply.send(result);
        }
        Cmd::Toast { id, text } => {
            let Some(entry) = engine.windows.iter().find(|entry| entry.id == id) else {
                return false;
            };
            let fence = unsafe { &mut *entry.ptr };
            fence.show_toast(&engine.gpu, text);
        }
        Cmd::Gestures(gestures) => {
            engine.gestures = gestures;
            for entry in &engine.windows {
                let fence = unsafe { &mut *entry.ptr };
                fence.apply_gestures(&engine.gpu, engine.gestures.clone());
            }
        }
        Cmd::Shutdown => {
            destroy_all(engine);
            if let Ok(mut map) = hwnds.lock() {
                map.clear();
            }
            return true;
        }
    }
    false
}

fn publish_hwnds(engine: &Engine, hwnds: &Mutex<HashMap<String, isize>>) {
    if let Ok(mut map) = hwnds.lock() {
        map.clear();
        for entry in &engine.windows {
            map.insert(entry.id.clone(), entry.hwnd.0 as isize);
        }
    }
}

fn destroy_all(engine: &mut Engine) {
    let hwnds: Vec<HWND> = engine.windows.iter().map(|entry| entry.hwnd).collect();
    for hwnd in hwnds {
        drop_target::detach(hwnd.0 as isize);
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
    engine.windows.clear();
}

fn upsert(engine: &mut Engine, frame: Frame) -> Result<()> {
    if let Some(index) = engine.windows.iter().position(|entry| entry.id == frame.id) {
        let fence = unsafe { &mut *engine.windows[index].ptr };
        fence.update(&engine.gpu, frame)?;
        return Ok(());
    }
    let mut fence = Box::new(FenceWindow::new(&engine.gpu, frame)?);
    fence.gestures = engine.gestures.clone();
    let hwnd = fence.hwnd;
    let ptr = &mut *fence as *mut FenceWindow;
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        hexbench_core::sys::set_no_activate(hwnd.0 as isize, true);
        hexbench_core::sys::round_window_corners(hwnd.0 as isize);
        hexbench_core::sys::anchor_above_desktop(hwnd.0 as isize);
    }
    if let Err(error) = fence.render(&engine.gpu) {
        // 窗口已经显示、USERDATA 也已经指向这个 Box：直接返回会让 Box 在这里
        // 析构，而窗口还活着。之后任何一条窗口消息都会解引用已释放的内存。
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(hwnd);
        }
        return Err(error);
    }
    // 外部拖进来的文件：OLE 目标登记在这条渲染线程上——窗口属于它、消息
    // 循环也在它上面，回调里只留快照和事件出口，不碰窗口本身。
    {
        let state = Arc::clone(&fence.drop);
        let sink = Arc::clone(&engine.sink);
        let id = fence.id.clone();
        let attach_id = id.clone();
        let raw = hwnd.0 as isize;
        let callback = Box::new(move |event: DropEvent| match event {
            DropEvent::Enter { x, y, keys, .. } | DropEvent::Over { x, y, keys } => {
                post_drop_point(raw, x, y);
                drop_effect(keys)
            }
            DropEvent::Leave => {
                post_drop_point(raw, -1, -1);
                None
            }
            DropEvent::Drop { paths, x, y, keys } => {
                // 悬停在文件夹格子上就落进那个文件夹，否则落进当前目录。
                let dest = state
                    .lock()
                    .ok()
                    .and_then(|snapshot| snapshot.destination(x as f32, y as f32));
                if let Some(dest) = dest {
                    let paths: Vec<String> = paths
                        .iter()
                        .map(|path| path.to_string_lossy().to_string())
                        .collect();
                    if !paths.is_empty() {
                        sink(Event::Drop {
                            id: id.clone(),
                            dest,
                            paths,
                            // 和返回给 OLE 的效果保持一致：说了 COPY 就真的复制。
                            copy: keys & MK_CONTROL != 0,
                        });
                    }
                }
                post_drop_point(raw, -1, -1);
                drop_effect(keys)
            }
        });
        match drop_target::attach(raw, callback) {
            Ok(()) => log::info!("native fence {attach_id}: 拖放目标已登记"),
            Err(error) => log::warn!("native fence {attach_id}: 拖放目标登记失败: {error}"),
        }
    }
    // 坑 3：DWM 在窗口第一次可见之后才把合成目标接进来，等它挂上再补一帧。
    unsafe {
        SetTimer(Some(hwnd), TIMER_FIRST_FRAME, 80, None);
    }
    let id = fence.id.clone();
    let _ = Box::into_raw(fence);
    engine.windows.push(WindowEntry { id, hwnd, ptr });
    Ok(())
}

/// 拖拽经过时让渲染线程把光标下的格子点亮（x < 0 = 清掉）。
fn post_drop_point(hwnd: isize, x: i32, y: i32) {
    let packed: isize = if x < 0 {
        -1
    } else {
        ((x as u32 & 0xffff) | ((y as u32 & 0xffff) << 16)) as isize
    };
    let window = HWND(hwnd as *mut core::ffi::c_void);
    let _ = unsafe { PostMessageW(Some(window), WM_FENCE_DRAG, WPARAM(0), LPARAM(packed)) };
}

fn drop_effect(keys: u32) -> Option<u32> {
    Some(if keys & MK_CONTROL != 0 {
        DROPEFFECT_COPY
    } else {
        DROPEFFECT_MOVE
    })
}

/// 配置文件被手改坏也不至于滑半天不动：夹到 20–400px（和网页版一致）。
fn gesture_distance(value: u32) -> f32 {
    value.clamp(20, 400) as f32
}

/// 手势轨迹：和网页版 `gesture.tsx` 一样，以相邻采样点的中点为终点、
/// 采样点本身为控制点画二次曲线。整条轨迹是一条路径，只描一次边——
/// 逐段 `DrawLine` 时每个拐点都会把半透明再叠一层，线看着一格一格的。
fn gesture_path(factory: &ID2D1Factory1, points: &[(f32, f32)]) -> Result<ID2D1PathGeometry> {
    let geometry = unsafe { factory.CreatePathGeometry()? };
    let sink = unsafe { geometry.Open()? };
    unsafe {
        let (start_x, start_y) = points[0];
        sink.BeginFigure(
            Vector2 {
                X: start_x,
                Y: start_y,
            },
            D2D1_FIGURE_BEGIN_FILLED,
        );
        if points.len() == 1 {
            // 刚判定还没动：画一段近似为零的线，圆头笔帽补成一个圆点。
            sink.AddLine(Vector2 {
                X: start_x + 0.01,
                Y: start_y,
            });
        } else {
            for index in 1..points.len() - 1 {
                let (x, y) = points[index];
                let (next_x, next_y) = points[index + 1];
                let segment = D2D1_QUADRATIC_BEZIER_SEGMENT {
                    point1: Vector2 { X: x, Y: y },
                    point2: Vector2 {
                        X: (x + next_x) * 0.5,
                        Y: (y + next_y) * 0.5,
                    },
                };
                sink.AddQuadraticBezier(&segment);
            }
            let (last_x, last_y) = points[points.len() - 1];
            sink.AddLine(Vector2 { X: last_x, Y: last_y });
        }
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        sink.Close()?;
    }
    Ok(geometry.into())
}

/// 横向位移决定动作；默认向左后退，开了「左右互换」就反过来。
fn gesture_back(dx: f32, invert: bool) -> bool {
    if dx < 0.0 { !invert } else { invert }
}

fn bench(engine: &Engine, fence: &mut FenceWindow, frames: usize) -> Option<Bench> {
    if frames == 0 || fence.items.is_empty() {
        return None;
    }
    let saved_scroll = fence.scroll;
    let saved_hover = fence.hover;
    let max = fence.max_scroll();
    let mut samples = Vec::with_capacity(frames);
    for index in 0..frames {
        fence.scroll = if max > 0.0 {
            (index as f32 * 5.0) % max
        } else {
            0.0
        };
        fence.hover = Some(index % fence.items.len());
        let started = Instant::now();
        let _ = fence.render(&engine.gpu);
        samples.push(started.elapsed().as_micros() as u64);
    }
    // 基准测试把滚动位置来回拨了一遍：恢复时要连拖放快照一起还原。
    fence.set_scroll(saved_scroll);
    fence.hover = saved_hover;
    let _ = fence.render(&engine.gpu);
    samples.sort_unstable();
    Some(Bench {
        frames,
        avg_us: samples.iter().sum::<u64>() as f64 / samples.len() as f64,
        p50_us: samples[samples.len() / 2],
        p95_us: samples[samples.len() * 95 / 100],
        max_us: *samples.last().unwrap(),
    })
}

// ---------- 一个格子 ----------

struct ItemView {
    name: String,
    path: String,
    is_dir: bool,
    layout: Option<IDWriteTextLayout>,
    icon: Option<ID2D1Bitmap1>,
    tried: bool,
    /// 列表视图的修改时间 / 大小，进帧时排成 UTF-16，画的时候不用再转。
    time_text: Vec<u16>,
    size_text: Vec<u16>,
}

/// 标题条上的一截面包屑。第 0 段是绑定目录（用格子标题），后面是子目录。
struct NavSeg {
    path: String,
    layout: Option<IDWriteTextLayout>,
    /// 文字宽度；热区还要加上左右各 6px 的 padding。
    width: f32,
    x: f32,
}

struct Brushes {
    bg: ID2D1SolidColorBrush,
    header: ID2D1SolidColorBrush,
    text: ID2D1SolidColorBrush,
    muted: ID2D1SolidColorBrush,
    line: ID2D1SolidColorBrush,
    hover: ID2D1SolidColorBrush,
    /// 单击选中：比 hover 深一档，和网页版的 `--pick` 一致。
    pick: ID2D1SolidColorBrush,
    scroll: ID2D1SolidColorBrush,
    /// 手势轨迹：和 fence.html 的 `--gesture-line` / `--gesture-glow` 一致。
    gesture_line: ID2D1SolidColorBrush,
    gesture_glow: ID2D1SolidColorBrush,
    /// 方向提示条：深色底 + 白字（和网页版一样，不跟主题）。
    label_bg: ID2D1SolidColorBrush,
    label_text: ID2D1SolidColorBrush,
    /// 历史到头了：提示画淡一档。
    label_dim: ID2D1SolidColorBrush,
}

impl Brushes {
    fn new(dc: &ID2D1DeviceContext, dark: bool, opacity: u32) -> Result<Brushes> {
        let alpha = (opacity.clamp(30, 100) as f32 / 100.0).clamp(0.3, 1.0);
        let header_alpha = (alpha - 0.12).max(0.3);
        Ok(Brushes {
            bg: solid(
                dc,
                if dark {
                    rgb(23, 29, 34, alpha)
                } else {
                    rgb(250, 252, 252, alpha)
                },
            )?,
            header: solid(
                dc,
                if dark {
                    rgb(32, 39, 45, header_alpha)
                } else {
                    rgb(237, 241, 243, header_alpha)
                },
            )?,
            text: solid(
                dc,
                if dark {
                    rgb(237, 243, 246, 1.0)
                } else {
                    rgb(24, 37, 44, 1.0)
                },
            )?,
            muted: solid(
                dc,
                if dark {
                    rgb(175, 190, 201, 1.0)
                } else {
                    rgb(80, 99, 110, 1.0)
                },
            )?,
            line: solid(
                dc,
                if dark {
                    rgb(255, 255, 255, 0.10)
                } else {
                    rgb(0, 0, 0, 0.09)
                },
            )?,
            hover: solid(
                dc,
                if dark {
                    rgb(190, 224, 240, 0.09)
                } else {
                    rgb(22, 47, 65, 0.07)
                },
            )?,
            pick: solid(
                dc,
                if dark {
                    rgb(114, 217, 200, 0.20)
                } else {
                    rgb(0, 109, 102, 0.15)
                },
            )?,
            // 滚动条要能看见：以前最浓也只有 10%，浅色壁纸上的格子等于没有。
            scroll: solid(
                dc,
                if dark {
                    rgb(255, 255, 255, 0.10 + alpha * 0.16)
                } else {
                    rgb(0, 0, 0, 0.10 + alpha * 0.16)
                },
            )?,
            gesture_line: solid(
                dc,
                if dark {
                    rgb(114, 217, 200, 0.85)
                } else {
                    rgb(0, 109, 102, 0.80)
                },
            )?,
            gesture_glow: solid(
                dc,
                if dark {
                    rgb(114, 217, 200, 0.20)
                } else {
                    rgb(0, 109, 102, 0.15)
                },
            )?,
            label_bg: solid(dc, rgb(24, 37, 44, 0.94))?,
            label_text: solid(dc, rgb(255, 255, 255, 1.0))?,
            label_dim: solid(dc, rgb(255, 255, 255, 0.45))?,
        })
    }
}

/// 左键按在条目上：拖出一段距离才真的发起 OLE 拖拽。
struct FileDrag {
    /// 拖出去的路径；按在已选中的条目上时是整组。
    paths: Vec<String>,
    origin: POINT,
}

/// 空白处按下拖出的选框（逻辑像素）。
struct Band {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    /// 按住 Ctrl 框选时保留原来的选中。
    base: Vec<String>,
}

/// 标题条右侧的小按钮，鼠标压在上面时给个底色和手型光标。
#[derive(Clone, Copy, PartialEq)]
enum HeadAction {
    Search,
    View,
    Dots,
}

impl Band {
    fn rect(&self) -> (f32, f32, f32, f32) {
        (
            self.x0.min(self.x1),
            self.y0.min(self.y1),
            self.x0.max(self.x1),
            self.y0.max(self.y1),
        )
    }
}

/// 底部短提示：排版好的文字 + 到点消失的时刻。
struct Toast {
    layout: IDWriteTextLayout,
    text_w: f32,
}

/// 提示停留多久（毫秒）。
const TOAST_MS: u32 = 2600;
const TIMER_TOAST: usize = 2;

/// 边缘 / 四角的可拉区（逻辑像素）。卷起时只认左右边。
const RESIZE_EDGE: f32 = 5.0;
const RESIZE_CORNER: f32 = 10.0;

/// 拖放回调在 OLE 里跑，窗口过程才拿得到 `FenceWindow`。这里留一份够用的
/// 快照：当前目录 + 文件夹格子占的位置（逻辑像素），松手时据此选落点。
#[derive(Default)]
struct DropSnapshot {
    dir: String,
    scale: f32,
    /// `(x, y, w, h, path)`，只放文件夹。
    folders: Vec<(f32, f32, f32, f32, String)>,
}

impl DropSnapshot {
    fn folder_at(&self, x: f32, y: f32) -> Option<&str> {
        self.folders
            .iter()
            .find(|(left, top, width, height, _)| {
                x >= *left && x < left + width && y >= *top && y < top + height
            })
            .map(|(_, _, _, _, path)| path.as_str())
    }

    /// 一次拖放的落点：压在文件夹格子上就进那个文件夹，否则进当前目录。
    /// OLE 回调和自动化验证共用这一份口径（`x` / `y` 是客户区物理像素）。
    fn destination(&self, x: f32, y: f32) -> Option<String> {
        let scale = if self.scale > 0.0 { self.scale } else { 1.0 };
        match self.folder_at(x / scale, y / scale) {
            Some(folder) => Some(folder.to_string()),
            None => (!self.dir.is_empty()).then(|| self.dir.clone()),
        }
    }
}

/// 右键手势的运行时状态（窗口逻辑坐标）。
struct Gesture {
    start_x: f32,
    start_y: f32,
    last_x: f32,
    last_y: f32,
    /// 已经判定成横向手势（超过起步距离且横向占优）。
    recognized: bool,
    /// 判定后往哪边走：true = 后退。
    back: bool,
    /// 轨迹采样点，只在显示轨迹时才收集。
    points: Vec<(f32, f32)>,
    /// 判定之后才抢鼠标捕获，普通右键不受影响。
    captured: bool,
}

/// 一次右键松手的结局：没划（照常弹菜单）/ 划了但不执行 / 要退或进。
enum GestureEnd {
    NotAGesture,
    Swallowed,
    Go(bool),
}

impl GestureEnd {
    fn go(self) -> Option<bool> {
        match self {
            GestureEnd::Go(back) => Some(back),
            _ => None,
        }
    }
}

struct FenceWindow {
    id: String,
    generation: u64,
    /// 上一次推帧时的内容指纹：一样就不重建条目 / 排版 / 过滤。
    content_signature: u64,
    /// 现在显示的目录；空白处右键菜单用。
    path: String,
    /// 绑定的根目录：面包屑和「返回」不越出这里。
    root: String,
    /// 进到子目录时从根到当前目录的每一层；根目录时为空。
    crumbs: Vec<Crumb>,
    hwnd: HWND,
    _target: IDCompositionTarget,
    visual: IDCompositionVisual,
    surface: IDCompositionSurface,
    dc: ID2D1DeviceContext,
    brushes: Brushes,
    dark: bool,
    opacity: u32,
    /// 窗口背后的磨砂材质现在是不是开着。
    frosted: bool,
    title: String,
    title_layout: Option<IDWriteTextLayout>,
    /// 列表视图顶部的列名（名称 / 修改时间 / 大小），当前排序列带箭头。
    head_name: Option<IDWriteTextLayout>,
    head_time: Option<IDWriteTextLayout>,
    head_size: Option<IDWriteTextLayout>,
    /// 面包屑的每一段（画出来的、可点的）。
    nav: Vec<NavSeg>,
    nav_sep: Option<IDWriteTextLayout>,
    nav_sep_w: f32,
    nav_more: Option<IDWriteTextLayout>,
    /// 路径太长、左边被省略时画一个「…」。
    nav_elided: bool,
    /// 鼠标压在哪一段面包屑上（0 起）。
    nav_hot: Option<usize>,
    empty_title_layout: Option<IDWriteTextLayout>,
    empty_layout: Option<IDWriteTextLayout>,
    /// 搜索没命中时的两行提示。
    empty_filter_title: Option<IDWriteTextLayout>,
    empty_filter_hint: Option<IDWriteTextLayout>,
    items: Vec<ItemView>,
    name_format: Option<IDWriteTextFormat>,
    /// 列表视图两列小字用的格式（右对齐、随 zoom 缩放）。
    meta_format: Option<IDWriteTextFormat>,
    /// 列名那一行用的格式（左对齐，字号同上）。
    head_format: Option<IDWriteTextFormat>,
    zoom: u32,
    rolled: bool,
    scroll: f32,
    hover: Option<usize>,
    /// 选中的条目（按路径记：重读目录后不会指错行）。多选时是整组。
    picked: Vec<String>,
    /// Shift 连选的锚点。
    anchor: Option<String>,
    /// 在已选中的条目上按下：没拖动就收窄成这一项（和资源管理器的手感一致）。
    collapse: Option<String>,
    /// 空白处拖出来的框选。
    band: Option<Band>,
    /// 标题条右侧悬停的按钮。
    hot_action: Option<HeadAction>,
    /// 列表视图顶部悬停的列（排序键）。
    head_hot: Option<&'static str>,
    /// 搜索框里的词：只显示名字包含它的条目。
    filter: String,
    /// `items` 里当前显示出来的那些（下标）；没搜索时就是全部。
    shown: Vec<usize>,
    /// 搜索框开着时的弹层窗口。
    search_popup: Option<HWND>,
    /// 键盘焦点在这格里（点了条目之后）：F2 改名、Delete 删除、Esc 取消。
    keyboard: bool,
    /// 进键盘会话之前的前台窗口：结束会话时把焦点还回去。
    keyboard_return: HWND,
    /// 左键按在「更多」按钮上：松手时再弹菜单。
    /// 在 `WM_LBUTTONDOWN` 里直接弹菜单会让按钮一直按着，菜单收不到后续鼠标输入。
    dots_down: bool,
    /// 右键手势设置（和快捷面板共用一份）。
    gestures: GestureSettings,
    /// 正在进行的右键手势。
    gesture: Option<Gesture>,
    /// 浏览历史里还能退 / 还能进的层数。
    back_count: usize,
    forward_count: usize,
    /// 手势方向提示的两段文字。
    gesture_back_layout: Option<IDWriteTextLayout>,
    gesture_forward_layout: Option<IDWriteTextLayout>,
    gesture_back_w: f32,
    gesture_forward_w: f32,
    /// 标题菜单：收纳盒、规则数量、当前排序。
    is_bucket: bool,
    rule_count: usize,
    sort_key: String,
    sort_dir: i32,
    /// 锁定位置：标题条拖不动、边角也拉不了。
    locked: bool,
    /// 列表视图（一行一个）；false = 图标网格。
    list: bool,
    /// 左键按在条目上还没松：拖出格子时用。
    file_drag: Option<FileDrag>,
    /// 当前那条短提示。
    toast: Option<Toast>,
    /// 拖放回调看的那份快照（当前目录 / 文件夹位置）。
    drop: Arc<Mutex<DropSnapshot>>,
    tracking_leave: bool,
    scale: f32,
    logical_w: f32,
    logical_h: f32,
    px_w: u32,
    px_h: u32,
    // 排版参数（逻辑像素），layout() 时按 zoom 算好。
    cell_w: f32,
    cell_h: f32,
    gap: f32,
    pad: f32,
    icon_size: f32,
    name_size: f32,
    list_row_h: f32,
    list_icon: f32,
}

impl FenceWindow {
    fn new(gpu: &Gpu, frame: Frame) -> Result<FenceWindow> {
        let [x, y, _, _] = frame.rect;
        let mut consts = LayoutConsts::for_frame(&frame);
        let px_w = (consts.logical_w * 1.0).round().max(1.0) as u32;
        let mut px_h = (consts.logical_h).round().max(1.0) as u32;
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
                w!("HexBenchNativeFence"),
                &HSTRING::from(frame.title.as_str()),
                WS_POPUP,
                x,
                y,
                px_w as i32,
                px_h as i32,
                None,
                None,
                Some(gpu.instance),
                None,
            )?
        };
        let scale = {
            let dpi = unsafe { GetDpiForWindow(hwnd) } as f32;
            if dpi > 0.0 { dpi / 96.0 } else { 1.0 }
        };
        let mut rect = RECT::default();
        unsafe {
            let _ = GetClientRect(hwnd, &mut rect);
        }
        let actual_w = (rect.right - rect.left).max(1) as u32;
        let actual_h = (rect.bottom - rect.top).max(1) as u32;
        consts.logical_w = actual_w as f32 / scale;
        consts.logical_h = actual_h as f32 / scale;
        if frame.rolled {
            px_h = header_px(scale);
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    x,
                    y,
                    actual_w as i32,
                    px_h as i32,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            consts.logical_h = px_h as f32 / scale;
        }
        // 建好之后任何一步失败都要把窗口销毁，否则会留下一个没有 userdata、
        // 也没有 surface 的空窗口。
        let content_frame = frame.clone();
        let built: Result<FenceWindow> = (|| {
            let target = unsafe { gpu.dcomp.CreateTargetForHwnd(hwnd, false)? };
            let visual = unsafe { gpu.dcomp.CreateVisual()? };
            let surface = unsafe {
                gpu.dcomp.CreateSurface(
                    actual_w,
                    px_h,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_ALPHA_MODE_PREMULTIPLIED,
                )?
            };
            unsafe {
                visual.SetContent(&surface)?;
                target.SetRoot(&visual)?;
                gpu.dcomp.Commit()?;
            }
            let dc = unsafe { gpu.device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)? };
            let brushes = Brushes::new(&dc, frame.dark, frame.opacity)?;
            Ok(FenceWindow {
                id: frame.id,
                generation: frame.generation,
                content_signature: 0,
                path: frame.path,
                root: frame.root,
                crumbs: frame.crumbs,
                hwnd,
                _target: target,
                visual,
                surface,
                dc,
                brushes,
                dark: frame.dark,
                opacity: frame.opacity,
                // 磨砂在窗口建好之后立刻按设置上，下面 `apply_backdrop` 再补一次。
                frosted: false,
                title: frame.title,
                title_layout: None,
                head_name: None,
                head_time: None,
                head_size: None,
                nav: Vec::new(),
                nav_sep: None,
                nav_sep_w: 8.0,
                nav_more: None,
                nav_elided: false,
                nav_hot: None,
                empty_title_layout: None,
                empty_layout: None,
                empty_filter_title: None,
                empty_filter_hint: None,
                items: Vec::new(),
                name_format: None,
                meta_format: None,
                head_format: None,
                zoom: frame.zoom,
                rolled: frame.rolled,
                scroll: 0.0,
                hover: None,
                picked: Vec::new(),
                anchor: None,
                collapse: None,
                band: None,
                hot_action: None,
                head_hot: None,
                filter: String::new(),
                shown: Vec::new(),
                search_popup: None,
                dots_down: false,
                keyboard: false,
                keyboard_return: HWND::default(),
                gestures: GestureSettings::default(),
                gesture: None,
                back_count: 0,
                forward_count: 0,
                gesture_back_layout: None,
                gesture_forward_layout: None,
                gesture_back_w: 0.0,
                gesture_forward_w: 0.0,
                is_bucket: frame.is_bucket,
                rule_count: frame.rule_count,
                sort_key: frame.sort_key,
                sort_dir: frame.sort_dir,
                locked: frame.locked,
                list: frame.list,
                file_drag: None,
                toast: None,
                drop: Arc::new(Mutex::new(DropSnapshot {
                    dir: String::new(),
                    scale: 1.0,
                    folders: Vec::new(),
                })),
                tracking_leave: false,
                scale,
                logical_w: consts.logical_w,
                logical_h: consts.logical_h,
                px_w: actual_w,
                px_h,
                cell_w: safe(consts.cell_w, CELL_W),
                cell_h: safe(consts.cell_h, CELL_H),
                gap: safe(consts.gap, CELL_GAP),
                pad: safe(consts.pad, CELL_PAD),
                icon_size: safe(consts.icon_size, ICON_BASE),
                name_size: safe(consts.name_size, 11.0),
                list_row_h: safe(consts.list_row_h, LIST_ROW_H),
                list_icon: safe(consts.list_icon, LIST_ICON),
            })
        })();
        if built.is_err() {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
        let mut window = built?;
        window.set_content(gpu, content_frame);
        Ok(window)
    }

    fn update(&mut self, gpu: &Gpu, frame: Frame) -> Result<()> {
        let mut size_changed = false;
        let mut rect = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rect);
        }
        let current_w = (rect.right - rect.left).max(1) as u32;
        let current_h = (rect.bottom - rect.top).max(1) as u32;
        let scale = {
            let dpi = unsafe { GetDpiForWindow(self.hwnd) } as f32;
            if dpi > 0.0 { dpi / 96.0 } else { self.scale }
        };
        let target_h = if frame.rolled {
            header_px(scale)
        } else {
            frame.rect[3].max(1) as u32
        };
        let target_w = frame.rect[2].max(1) as u32;
        // 松手时归一化换算回来可能差一两个像素；为这 1px 再挪一次会看到抖动。
        let origin = self.window_origin();
        let far = (origin.0 - frame.rect[0]).abs() > 2 || (origin.1 - frame.rect[1]).abs() > 2;
        if current_w != target_w || current_h != target_h || far {
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    frame.rect[0],
                    frame.rect[1],
                    target_w as i32,
                    target_h as i32,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            size_changed = true;
        }
        if size_changed || (scale - self.scale).abs() > 0.01 {
            self.scale = scale;
            let mut rect = RECT::default();
            unsafe {
                let _ = GetClientRect(self.hwnd, &mut rect);
            }
            self.px_w = (rect.right - rect.left).max(1) as u32;
            self.px_h = (rect.bottom - rect.top).max(1) as u32;
            self.logical_w = self.px_w as f32 / scale;
            self.logical_h = self.px_h as f32 / scale;
            self.recreate_surface(gpu)?;
        }
        self.rolled = frame.rolled;
        let appearance_changed = self.dark != frame.dark || self.opacity != frame.opacity;
        if appearance_changed {
            self.dark = frame.dark;
            self.opacity = frame.opacity;
            self.brushes = Brushes::new(&self.dc, self.dark, self.opacity)?;
        }
        self.set_content(gpu, frame);
        self.render(gpu)
    }

    fn window_origin(&self) -> (i32, i32) {
        let mut rect = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut rect);
        }
        (rect.left, rect.top)
    }

    fn set_content(&mut self, gpu: &Gpu, frame: Frame) {
        let signature = content_signature(&frame);
        let previous_path = std::mem::replace(&mut self.path, frame.path);
        let navigated = !previous_path.eq_ignore_ascii_case(&self.path);
        self.generation = frame.generation;
        self.title = frame.title;
        self.root = frame.root;
        self.crumbs = frame.crumbs;
        self.zoom = frame.zoom;
        self.back_count = frame.back_count;
        self.forward_count = frame.forward_count;
        self.is_bucket = frame.is_bucket;
        self.rule_count = frame.rule_count;
        self.sort_key = frame.sort_key;
        self.sort_dir = frame.sort_dir;
        self.locked = frame.locked;
        self.set_frosted(frame.frosted);
        let list = frame.list;
        let view_changed = list != self.list;
        self.list = list;
        let consts = LayoutConsts::for_logical(frame.zoom, self.logical_w, self.logical_h);
        self.cell_w = safe(consts.cell_w, CELL_W);
        self.cell_h = safe(consts.cell_h, CELL_H);
        self.gap = safe(consts.gap, CELL_GAP);
        self.pad = safe(consts.pad, CELL_PAD);
        self.icon_size = safe(consts.icon_size, ICON_BASE);
        self.name_size = safe(consts.name_size, 11.0);
        self.list_row_h = safe(consts.list_row_h, LIST_ROW_H);
        self.list_icon = safe(consts.list_icon, LIST_ICON);
        if view_changed {
            // 换视图等于换了一套坐标：悬停 / 选中都不再指同一个东西。
            self.hover = None;
            self.picked.clear();
            self.anchor = None;
            self.collapse = None;
            self.band = None;
            self.set_scroll(0.0);
        }
        if !navigated && !view_changed && signature == self.content_signature {
            // 内容一模一样（只是 watcher 又推了一帧）：条目、排版、过滤都不用重来，
            // 已加载的图标也留着。
            return;
        }
        self.content_signature = signature;
        self.items = frame
            .items
            .into_iter()
            .map(
                |Item {
                     name,
                     path,
                     is_dir,
                     modified,
                     size,
                 }| ItemView {
                    name,
                    path,
                    is_dir,
                    layout: None,
                    icon: None,
                    tried: false,
                    time_text: format_time(modified, gpu.tz_offset, gpu.this_year)
                        .encode_utf16()
                        .collect(),
                    size_text: if is_dir {
                        Vec::new()
                    } else {
                        format_size(size).encode_utf16().collect()
                    },
                },
            )
            .collect();
        self.rebuild_layout(gpu);
        if navigated {
            // 换了一层：上一层的选中 / 悬停 / 滚动位置都没有意义了。
            self.hover = None;
            self.picked.clear();
            self.anchor = None;
            self.collapse = None;
            self.band = None;
            self.set_scroll(0.0);
            self.nav_hot = None;
        } else {
            self.hover = self.hover.filter(|index| *index < self.items.len());
            // 选中按路径记：文件没了就跟着去掉。
            self.picked
                .retain(|path| self.items.iter().any(|item| &item.path == path));
            self.anchor = self
                .anchor
                .take()
                .filter(|path| self.items.iter().any(|item| &item.path == path));
            // 条目变少 / 窗口变高之后滚动位置可能被夹小，快照要跟着更新。
            self.set_scroll(self.scroll);
        }
        self.apply_filter();
    }

    /// 按搜索词重算要显示哪些条目。滚动、悬停、框选都跟着作废——
    /// 它们指的都是旧坐标。
    fn apply_filter(&mut self) {
        let needle = self.filter.to_lowercase();
        self.shown.clear();
        if needle.is_empty() {
            self.shown.extend(0..self.items.len());
        } else {
            self.shown.extend(
                self.items
                    .iter()
                    .enumerate()
                    .filter(|(_, item)| item.name.to_lowercase().contains(&needle))
                    .map(|(index, _)| index),
            );
        }
        self.hover = None;
        self.band = None;
        self.collapse = None;
        self.set_scroll(self.scroll);
    }

    /// 按设置上 / 撤窗口背后的磨砂材质。DWM 的亚克力没有强度可调，只有有和没有。
    fn set_frosted(&mut self, frosted: bool) {
        if frosted == self.frosted {
            return;
        }
        self.frosted = frosted;
        let hwnd = self.hwnd.0 as isize;
        if frosted {
            if !hexbench_core::sys::acrylic(hwnd) {
                log::info!("fence {}: 磨砂不可用，卡片用纯透明", self.id);
            }
        } else {
            hexbench_core::sys::clear_acrylic(hwnd);
        }
    }

    fn body_h(&self) -> f32 {
        (self.logical_h - HEADER_H).max(0.0)
    }

    /// 列表视图顶部那一行列名占的高度（网格视图、卷起时是 0）。
    fn head_row_h(&self) -> f32 {
        if self.list && !self.rolled {
            LIST_HEAD_H
        } else {
            0.0
        }
    }

    /// 真正放条目的高度：标题条（和列名）下面那一段。
    fn view_h(&self) -> f32 {
        (self.body_h() - self.head_row_h()).max(0.0)
    }

    /// 标题条右侧三个按钮的左边界（从右往左：⋯ / 视图 / 搜索）。
    fn dots_left(&self) -> f32 {
        self.logical_w - DOTS_W
    }

    fn view_left(&self) -> f32 {
        self.dots_left() - 6.0 - VIEW_W
    }

    fn search_left(&self) -> f32 {
        self.view_left() - 6.0 - SEARCH_W
    }

    /// 标题条右侧的按钮命中。
    fn head_action_at(&self, x: f32, y: f32) -> Option<HeadAction> {
        if y >= HEADER_H {
            return None;
        }
        if x >= self.dots_left() {
            Some(HeadAction::Dots)
        } else if x >= self.view_left() && x < self.dots_left() - 6.0 {
            Some(HeadAction::View)
        } else if x >= self.search_left() && x < self.view_left() - 6.0 {
            Some(HeadAction::Search)
        } else {
            None
        }
    }

    /// 列表列名的命中：名称 / 修改时间 / 大小。
    fn head_key_at(&self, x: f32) -> Option<&'static str> {
        if self.head_row_h() <= 0.0 {
            return None;
        }
        let (time_left, size_left, right) = self.list_cols();
        if x >= self.pad && x < time_left {
            Some("name")
        } else if x >= time_left && x < size_left - 4.0 {
            Some("modified")
        } else if x >= size_left - 4.0 && x < right {
            Some("size")
        } else {
            None
        }
    }

    /// 列表视图的三列：名称列结束 / 时间列起点 / 大小列起点 / 右侧尽头。
    fn list_cols(&self) -> (f32, f32, f32) {
        let z = self.zoom as f32 / 100.0;
        let right = (self.logical_w - self.pad - 10.0).max(60.0);
        let size_left = right - COL_SIZE_W * z;
        let time_left = size_left - COL_TIME_W * z;
        (time_left, size_left, right)
    }

    fn columns(&self) -> usize {
        (((self.logical_w - 2.0 * self.pad + self.gap) / (self.cell_w + self.gap)).floor() as usize).max(1)
    }

    fn max_scroll(&self) -> f32 {
        let rows = self.shown.len();
        if self.rolled || rows == 0 {
            return 0.0;
        }
        let content = if self.list {
            (rows as f32 * (self.list_row_h + LIST_GAP) - LIST_GAP).max(0.0)
        } else {
            let cols = self.columns();
            let count = rows.div_ceil(cols);
            count as f32 * self.cell_h + count.saturating_sub(1) as f32 * self.gap
        };
        (2.0 * self.pad + content - self.view_h()).max(0.0)
    }

    /// 条目在窗口里的矩形（逻辑像素，已经算上滚动）。`index` 是**显示位置**
    /// （`shown` 的下标）。网格和列表只有这一处定义坐标，画、命中、拖放快照
    /// 都从这里取，换视图不会三处对不上。
    fn item_rect(&self, index: usize) -> (f32, f32, f32, f32) {
        if self.list {
            let y0 = HEADER_H + self.head_row_h() + self.pad - self.scroll;
            let y = y0 + index as f32 * (self.list_row_h + LIST_GAP);
            let w = (self.logical_w - 2.0 * self.pad - 6.0).max(20.0);
            (self.pad, y, w, self.list_row_h)
        } else {
            let cols = self.columns();
            let col = (index % cols) as f32;
            let row = (index / cols) as f32;
            let x = self.pad + col * (self.cell_w + self.gap);
            let y = HEADER_H + self.pad - self.scroll + row * (self.cell_h + self.gap);
            (x, y, self.cell_w, self.cell_h)
        }
    }

    fn shown_item(&self, position: usize) -> Option<&ItemView> {
        self.shown.get(position).and_then(|index| self.items.get(*index))
    }

    fn is_picked(&self, path: &str) -> bool {
        self.picked.iter().any(|picked| picked == path)
    }

    /// 当前选中的路径，按显示顺序（拖出 / 右键菜单用）。
    fn picked_paths(&self) -> Vec<String> {
        self.shown
            .iter()
            .filter_map(|index| self.items.get(*index))
            .filter(|item| self.is_picked(&item.path))
            .map(|item| item.path.clone())
            .collect()
    }

    fn select_only(&mut self, path: String) {
        self.picked.clear();
        self.picked.push(path.clone());
        self.anchor = Some(path);
        self.collapse = None;
    }

    fn toggle_pick(&mut self, path: String) {
        if let Some(position) = self.picked.iter().position(|picked| picked == &path) {
            self.picked.remove(position);
        } else {
            self.picked.push(path.clone());
        }
        self.anchor = Some(path);
        self.collapse = None;
    }

    /// Shift 连选：从锚点到这一行（按当前显示顺序，含两端）。
    fn select_through(&mut self, path: String) {
        let Some(anchor) = self.anchor.clone() else {
            self.select_only(path);
            return;
        };
        let mut paths = Vec::new();
        let mut from = None;
        let mut to = None;
        for (position, index) in self.shown.iter().enumerate() {
            let Some(item) = self.items.get(*index) else {
                continue;
            };
            if item.path == anchor {
                from = Some(position);
            }
            if item.path == path {
                to = Some(position);
            }
            paths.push(item.path.clone());
        }
        match (from, to) {
            (Some(from), Some(to)) => {
                self.picked = paths[from.min(to)..=from.max(to)].to_vec();
                self.collapse = None;
            }
            // 锚点被筛掉 / 换了目录：退化成单选。
            _ => self.select_only(path),
        }
    }

    /// 框选：所有和矩形有交集的条目（加上按住 Ctrl 之前的底子）。
    fn select_band(&mut self) {
        let Some(band) = &self.band else {
            return;
        };
        let (left, top, right, bottom) = band.rect();
        let mut picked = band.base.clone();
        for position in 0..self.shown.len() {
            let (tx, ty, tw, th) = self.item_rect(position);
            if tx >= right || tx + tw <= left || ty >= bottom || ty + th <= top {
                continue;
            }
            if let Some(item) = self.shown_item(position) {
                if !picked.iter().any(|path| path == &item.path) {
                    picked.push(item.path.clone());
                }
            }
        }
        self.picked = picked;
    }

    /// 标题条上的面包屑命中（热区含左右 6px 的 padding）。
    fn nav_at(&self, x: f32) -> Option<usize> {
        self.nav
            .iter()
            .position(|seg| x >= seg.x - 3.0 && x < seg.x + seg.width + 12.0)
    }

    /// 「返回」去哪儿：上一层面包屑；已经是最深一层就回绑定目录。
    fn back_path(&self) -> String {
        if self.crumbs.len() >= 2 {
            self.crumbs[self.crumbs.len() - 2].path.clone()
        } else {
            self.root.clone()
        }
    }

    fn tile_at(&self, x: f32, y: f32) -> Option<usize> {
        if self.rolled || y < HEADER_H + self.head_row_h() {
            return None;
        }
        for position in 0..self.shown.len() {
            let (tx, ty, tw, th) = self.item_rect(position);
            // 列表的行间那 2px 也别留成死区：点在上沿的缝里算点中它上面那一行。
            let th = if self.list { th + LIST_GAP } else { th };
            if x >= tx && x < tx + tw && y >= ty && y < ty + th {
                return Some(position);
            }
        }
        None
    }

    /// 边缘 / 四角命中：返回 `edge` 方向串（`n` `sw` 这类），和网页版同义。
    /// 四角优先；卷起时只有左右边能拉。
    fn edge_at(&self, x: f32, y: f32) -> Option<&'static str> {
        let w = self.logical_w;
        let h = self.logical_h;
        let left = x < RESIZE_EDGE;
        let right = x > w - RESIZE_EDGE;
        let near_left = x < RESIZE_CORNER;
        let near_right = x > w - RESIZE_CORNER;
        if self.rolled {
            return match (left, right) {
                (true, _) => Some("w"),
                (_, true) => Some("e"),
                _ => None,
            };
        }
        let near_top = y < RESIZE_CORNER;
        let near_bottom = y > h - RESIZE_CORNER;
        match (near_left, near_right, near_top, near_bottom) {
            (true, _, true, _) => Some("nw"),
            (_, true, true, _) => Some("ne"),
            (true, _, _, true) => Some("sw"),
            (_, true, _, true) => Some("se"),
            (true, _, _, _) => Some("w"),
            (_, true, _, _) => Some("e"),
            (_, _, true, _) => Some("n"),
            (_, _, _, true) => Some("s"),
            _ => None,
        }
    }

    /// 弹一条底部短提示；同一时间只留最新那条，重新计时。
    fn show_toast(&mut self, gpu: &Gpu, text: String) {
        let Some(layout) = make_layout(&gpu.dwrite, &text, &gpu.fmt_label, 520.0, 22.0) else {
            return;
        };
        let text_w = layout_width(&layout).min(500.0);
        self.toast = Some(Toast { layout, text_w });
        unsafe {
            // 重设同一个 id 的定时器会覆盖旧的，不会叠出两条。
            let _ = SetTimer(Some(self.hwnd), TIMER_TOAST, TOAST_MS, None);
        }
        let _ = self.render(gpu);
    }

    /// 设置页改了手势：开关关掉时把进行中的手势也收掉。
    fn apply_gestures(&mut self, gpu: &Gpu, gestures: GestureSettings) {
        self.gestures = gestures;
        if !self.gestures.enabled {
            self.cancel_gesture();
        }
        let _ = self.render(gpu);
    }

    /// 收掉进行中的手势（设置关掉 / 鼠标捕获被抢走）。
    fn cancel_gesture(&mut self) {
        if let Some(gesture) = self.gesture.take() {
            if gesture.captured {
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
        }
    }

    /// 右键按住移动：过了起步距离、横向占优才判成手势；之后按需画轨迹。
    fn move_gesture(&mut self, hwnd: HWND, x: f32, y: f32, gpu: &Gpu) {
        let Some(mut gesture) = self.gesture.take() else {
            return;
        };
        gesture.last_x = x;
        gesture.last_y = y;
        let dx = x - gesture.start_x;
        let dy = y - gesture.start_y;
        if !gesture.recognized {
            if (dx * dx + dy * dy).sqrt() < GESTURE_START {
                self.gesture = Some(gesture);
                return;
            }
            // 竖着划不算：右键上下拖更像是在选一行，不把人导航走。
            if dx.abs() < dy.abs() * 1.2 {
                self.gesture = Some(gesture);
                return;
            }
            gesture.recognized = true;
            if !gesture.captured {
                // 判定之后才抢捕获：划到格子外面也还能收尾，普通右键不受影响。
                unsafe {
                    SetCapture(hwnd);
                }
                gesture.captured = true;
            }
            if self.gestures.show_trail {
                gesture.points.push((gesture.start_x, gesture.start_y));
            }
        }
        gesture.back = gesture_back(dx, self.gestures.invert_direction);
        if self.gestures.show_trail {
            let far = gesture
                .points
                .last()
                .map(|(px, py)| ((x - px).powi(2) + (y - py).powi(2)).sqrt() >= 2.5)
                .unwrap_or(true);
            if far {
                gesture.points.push((x, y));
                // 划得再长也只留一段尾巴，别一直涨内存。
                if gesture.points.len() > 600 {
                    gesture.points.remove(1);
                }
            }
        }
        self.gesture = Some(gesture);
        let _ = self.render(gpu);
    }

    /// 松手：返回要不要退 / 进。判成手势但没划够、或者历史到头，也会吞掉菜单。
    fn finish_gesture(&mut self, x: f32) -> GestureEnd {
        let Some(gesture) = self.gesture.take() else {
            return GestureEnd::NotAGesture;
        };
        if gesture.captured {
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        if !gesture.recognized {
            return GestureEnd::NotAGesture;
        }
        let dx = x - gesture.start_x;
        if dx.abs() < gesture_distance(self.gestures.trigger_distance) {
            return GestureEnd::Swallowed;
        }
        let back = gesture_back(dx, self.gestures.invert_direction);
        let available = if back { self.back_count } else { self.forward_count };
        if available == 0 {
            GestureEnd::Swallowed
        } else {
            GestureEnd::Go(back)
        }
    }

    fn rebuild_layout(&mut self, gpu: &Gpu) {
        let dwrite = &gpu.dwrite;
        // 标题 / 面包屑要让开右边三个按钮。
        let title_width = (self.search_left() - 34.0 - 6.0).max(20.0);
        self.title_layout = make_layout(dwrite, &self.title, &gpu.fmt_title, title_width, HEADER_H);

        // 进了子目录：标题位置换成面包屑（根标题 › 子目录 › …），每段可点。
        self.nav.clear();
        self.nav_elided = false;
        self.nav_hot = None;
        if self.crumbs.is_empty() {
            self.nav_sep = None;
            self.nav_more = None;
        } else {
            self.nav_sep = make_layout(dwrite, "›", &gpu.fmt_crumb, 16.0, HEADER_H);
            self.nav_sep_w = self.nav_sep.as_ref().map(layout_width).unwrap_or(8.0);
            self.nav_more = make_layout(dwrite, "…", &gpu.fmt_crumb, 16.0, HEADER_H);
            let labels = std::iter::once((self.title.clone(), self.root.clone())).chain(
                self.crumbs
                    .iter()
                    .map(|crumb| (crumb.name.clone(), crumb.path.clone())),
            );
            for (label, path) in labels {
                let layout = make_layout(dwrite, &label, &gpu.fmt_crumb, 160.0, HEADER_H);
                let width = layout.as_ref().map(layout_width).unwrap_or(0.0);
                self.nav.push(NavSeg {
                    path,
                    layout,
                    width,
                    x: 0.0,
                });
            }
            // 太长就从最外层开始省略，只留「…」；最后一段（当前目录）总在。
            let available = (self.search_left() - NAV_START - 8.0).max(60.0);
            loop {
                let mut x = NAV_START + if self.nav_elided { 16.0 } else { 0.0 };
                let count = self.nav.len();
                for (index, seg) in self.nav.iter_mut().enumerate() {
                    seg.x = x;
                    x += seg.width + 12.0;
                    if index + 1 < count {
                        x += self.nav_sep_w + 6.0;
                    }
                }
                if x - NAV_START <= available || self.nav.len() <= 1 {
                    break;
                }
                self.nav.remove(0);
                self.nav_elided = true;
            }
        }
        let empty_width = (self.logical_w - 36.0).max(20.0);
        self.empty_title_layout = make_layout(dwrite, "这里是空的", &gpu.fmt_empty_title, empty_width, 24.0);
        self.empty_layout = make_layout(
            dwrite,
            "把文件拖进来，或右键新建",
            &gpu.fmt_empty,
            empty_width,
            22.0,
        );
        self.empty_filter_title =
            make_layout(dwrite, "没有匹配的条目", &gpu.fmt_empty_title, empty_width, 24.0);
        self.empty_filter_hint = make_layout(
            dwrite,
            "换个关键词，或按 Esc 清空筛选",
            &gpu.fmt_empty,
            empty_width,
            22.0,
        );
        self.name_format = None;
        self.meta_format = None;
        self.head_format = None;
        self.head_name = None;
        self.head_time = None;
        self.head_size = None;
        // 列表视图的小字（时间 / 大小 / 列名）：字号跟着 zoom 走。
        let meta_size = (10.5 * self.zoom as f32 / 100.0).max(9.0);
        self.meta_format = make_meta_format(dwrite, meta_size, true);
        self.head_format = make_meta_format(dwrite, meta_size, false);
        if let Some(format) = &self.head_format {
            let arrow = |key: &str| {
                if self.sort_key != key {
                    ""
                } else if self.sort_dir < 0 {
                    " ↓"
                } else {
                    " ↑"
                }
            };
            let (time_left, size_left, right) = self.list_cols();
            self.head_name = make_layout(
                dwrite,
                &format!("名称{}", arrow("name")),
                format,
                (time_left - self.pad).max(20.0),
                LIST_HEAD_H,
            );
            self.head_time = make_layout(
                dwrite,
                &format!("修改时间{}", arrow("modified")),
                format,
                (size_left - time_left - 8.0).max(20.0),
                LIST_HEAD_H,
            );
            self.head_size = make_layout(
                dwrite,
                &format!("大小{}", arrow("size")),
                format,
                (right - size_left).max(20.0),
                LIST_HEAD_H,
            );
        }
        if !self.items.is_empty() {
            let size = self.name_size;
            let format = unsafe {
                dwrite.CreateTextFormat(
                    w!("Segoe UI Variable Text"),
                    None,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("zh-CN"),
                )
            }
            .ok();
            if let Some(format) = &format {
                unsafe {
                    if self.list {
                        // 列表：名字在图标右边、单行，放不下就省略。
                        let _ = format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                        let _ = format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                        let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                    } else {
                        let _ = format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                        let _ = format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
                        let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_EMERGENCY_BREAK);
                    }
                }
                let _ = set_trimming(dwrite, format);
            }
            let (width, height) = if self.list {
                // 名字让开右边的「修改时间 / 大小」两列。
                let (time_left, ..) = self.list_cols();
                let name_left = self.pad + 8.0 + self.list_icon + 8.0;
                ((time_left - name_left - 10.0).max(20.0), self.list_row_h)
            } else {
                let width = (self.cell_w - 6.0).max(10.0);
                let height = (self.cell_h - (NAME_TOP_PAD + self.icon_size + 4.0) - 4.0).max(12.0);
                (width, height)
            };
            if let Some(format) = &format {
                for item in &mut self.items {
                    item.layout = make_layout(dwrite, &item.name, format, width, height);
                }
            }
            self.name_format = format;
        }
        // 手势方向提示：两段文字预先排好，划动时只量一下宽度。
        self.gesture_back_layout = make_layout(dwrite, "← 后退", &gpu.fmt_label, 120.0, 22.0);
        self.gesture_forward_layout = make_layout(dwrite, "→ 前进", &gpu.fmt_label, 120.0, 22.0);
        self.gesture_back_w = self
            .gesture_back_layout
            .as_ref()
            .map(layout_width)
            .unwrap_or(48.0);
        self.gesture_forward_w = self
            .gesture_forward_layout
            .as_ref()
            .map(layout_width)
            .unwrap_or(48.0);
        self.sync_drop_snapshot();
    }

    /// 改滚动位置，同时重建拖放快照。
    ///
    /// 快照里存的是文件夹此刻在窗口里的位置，而 OLE 的拖放回调跑在窗口过程
    /// 外面、只能看这份拷贝：滚动后不重建，高亮的是新位置上的文件夹，松手却
    /// 按上一屏的位置挑落点，文件就掉进别的文件夹里了。
    fn set_scroll(&mut self, value: f32) {
        self.scroll = value.clamp(0.0, self.max_scroll());
        self.sync_drop_snapshot();
    }

    /// 把当前目录和文件夹格子的位置写进拖放快照：OLE 回调在窗口过程外面跑，
    /// 只能看这份拷贝。
    fn sync_drop_snapshot(&self) {
        let mut folders = Vec::new();
        if !self.rolled {
            // 只登记屏幕上真显示出来的文件夹：搜索筛掉的条目拖不上去。
            for position in 0..self.shown.len() {
                let Some(item) = self.shown_item(position) else {
                    continue;
                };
                if !item.is_dir {
                    continue;
                }
                let (x, y, w, h) = self.item_rect(position);
                folders.push((x, y, w, h, item.path.clone()));
            }
        }
        if let Ok(mut snapshot) = self.drop.lock() {
            snapshot.dir = self.path.clone();
            snapshot.scale = self.scale;
            snapshot.folders = folders;
        }
    }

    fn recreate_surface(&mut self, gpu: &Gpu) -> Result<()> {
        let surface = unsafe {
            gpu.dcomp.CreateSurface(
                self.px_w,
                self.px_h,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_ALPHA_MODE_PREMULTIPLIED,
            )?
        };
        unsafe {
            self.visual.SetContent(&surface)?;
            self.surface = surface;
            gpu.dcomp.Commit()?;
        }
        // 尺寸变了文字换行也跟着变。
        self.rebuild_layout(gpu);
        Ok(())
    }

    fn render(&mut self, gpu: &Gpu) -> Result<()> {
        let update = RECT {
            left: 0,
            top: 0,
            right: self.px_w as i32,
            bottom: self.px_h as i32,
        };
        let mut offset = POINT::default();
        let surface: IDXGISurface = unsafe { self.surface.BeginDraw(Some(&update), &mut offset)? };
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: self.scale * 96.0,
            dpiY: self.scale * 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: ManuallyDrop::new(None),
        };
        // 坑 2：每个 BeginDraw 都要重新包一层可以当 target 的位图。
        let bitmap = unsafe { self.dc.CreateBitmapFromDxgiSurface(&surface, Some(&props))? };
        let base = Matrix3x2 {
            M11: 1.0,
            M12: 0.0,
            M21: 0.0,
            M22: 1.0,
            M31: offset.x as f32 / self.scale,
            M32: offset.y as f32 / self.scale,
        };
        let drawn = unsafe {
            self.dc.SetTarget(&bitmap);
            self.dc.SetDpi(self.scale * 96.0, self.scale * 96.0);
            self.dc.BeginDraw();
            // 坑 1：DComp 返回的是图集里的一块，要按 offset 平移。
            self.dc.SetTransform(&base);
            let transparent = rgb(0, 0, 0, 0.0);
            self.dc.Clear(Some(&transparent));
            self.paint(gpu, &base);
            let drawn = self.dc.EndDraw(None, None);
            self.dc.SetTarget(None::<&ID2D1Image>);
            drawn
        };
        // 不管画没画成，都要把 surface 这次绘制会话收掉：留在 BeginDraw 状态的话，
        // 之后每次 BeginDraw 都会失败，这一格就再也不刷新了（设备重置、驱动更新、
        // 远程桌面切换都会走到这里）。
        let finished = unsafe { self.surface.EndDraw() };
        drawn?;
        finished?;
        unsafe {
            gpu.dcomp.Commit()?;
        }
        Ok(())
    }

    /// 画一个标题条图标。几何体已经按显示尺寸烘好、以原点为中心，这里只平移。
    fn draw_icon(
        &self,
        gpu: &Gpu,
        icon: &ID2D1PathGeometry,
        stroke: f32,
        center: Vector2,
        brush: &ID2D1Brush,
        base: &Matrix3x2,
    ) {
        let transform = Matrix3x2 {
            M11: 1.0,
            M12: 0.0,
            M21: 0.0,
            M22: 1.0,
            M31: base.M31 + center.X,
            M32: base.M32 + center.Y,
        };
        unsafe {
            self.dc.SetTransform(&transform);
            self.dc.DrawGeometry(icon, brush, stroke, Some(&gpu.stroke));
            self.dc.SetTransform(base);
        }
    }

    fn paint(&self, gpu: &Gpu, base: &Matrix3x2) {
        let w = self.logical_w;
        let h = self.logical_h;
        let dc = &self.dc;
        let card = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: 0.5,
                top: 0.5,
                right: w - 0.5,
                bottom: h - 0.5,
            },
            radiusX: RADIUS,
            radiusY: RADIUS,
        };
        let head_h = HEADER_H.min(h);
        let head = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: 0.5,
                top: 0.5,
                right: w - 0.5,
                bottom: head_h + RADIUS,
            },
            radiusX: RADIUS,
            radiusY: RADIUS,
        };
        unsafe {
            dc.FillRoundedRectangle(&card, &self.brushes.bg);
            // 表头背景要画到 HEADER_H + RADIUS，把圆角矩形下面两个角压成直边；
            // 但多出来的这一段不能露进正文，否则分割线下面会多出一条 8px 的
            // 表头色带（展开的格子顶部看着就像「多了一点 UI」）。裁到表头高度。
            let head_clip = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: w,
                bottom: head_h,
            };
            dc.PushAxisAlignedClip(&head_clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            dc.FillRoundedRectangle(&head, &self.brushes.header);
            dc.PopAxisAlignedClip();
            if !self.rolled {
                let line = D2D_RECT_F {
                    left: 0.0,
                    top: HEADER_H - 1.0,
                    right: w,
                    bottom: HEADER_H,
                };
                dc.FillRectangle(&line, &self.brushes.line);
            }
            dc.DrawRoundedRectangle(&card, &self.brushes.line, 1.0, None);
        }

        if self.crumbs.is_empty() {
            // 根目录：文件夹轮廓 + 标题。
            self.draw_icon(
                gpu,
                &gpu.icon_folder,
                2.0 * FOLDER_ICON / 24.0,
                Vector2 {
                    X: 18.0,
                    Y: HEADER_H / 2.0,
                },
                &self.brushes.muted,
                base,
            );
            if let Some(layout) = &self.title_layout {
                unsafe {
                    dc.DrawTextLayout(
                        Vector2 { X: 34.0, Y: 0.0 },
                        layout,
                        &self.brushes.text,
                        D2D1_DRAW_TEXT_OPTIONS_NONE,
                    );
                }
            }
        } else {
            // 子目录：左边「‹」返回，右边面包屑，最后一段是当前目录。
            self.draw_icon(
                gpu,
                &gpu.icon_chevron,
                2.0 * CHEVRON_ICON / 24.0,
                Vector2 {
                    X: 18.0,
                    Y: HEADER_H / 2.0,
                },
                &self.brushes.muted,
                base,
            );
            if let Some(layout) = &self.nav_more {
                if self.nav_elided {
                    unsafe {
                        dc.DrawTextLayout(
                            Vector2 { X: NAV_START, Y: 0.0 },
                            layout,
                            &self.brushes.muted,
                            D2D1_DRAW_TEXT_OPTIONS_NONE,
                        );
                    }
                }
            }
            for (index, seg) in self.nav.iter().enumerate() {
                if self.nav_hot == Some(index) {
                    let highlight = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: seg.x - 2.0,
                            top: 9.0,
                            right: seg.x + seg.width + 10.0,
                            bottom: HEADER_H - 9.0,
                        },
                        radiusX: 6.0,
                        radiusY: 6.0,
                    };
                    unsafe {
                        dc.FillRoundedRectangle(&highlight, &self.brushes.hover);
                    }
                }
                if let Some(sep) = &self.nav_sep {
                    if index > 0 {
                        unsafe {
                            dc.DrawTextLayout(
                                Vector2 {
                                    X: seg.x - self.nav_sep_w - 5.0,
                                    Y: 0.0,
                                },
                                sep,
                                &self.brushes.muted,
                                D2D1_DRAW_TEXT_OPTIONS_NONE,
                            );
                        }
                    }
                }
                if let Some(layout) = &seg.layout {
                    let last = index + 1 == self.nav.len();
                    unsafe {
                        dc.DrawTextLayout(
                            Vector2 {
                                X: seg.x + 6.0,
                                Y: 0.0,
                            },
                            layout,
                            if last {
                                &self.brushes.text
                            } else {
                                &self.brushes.muted
                            },
                            D2D1_DRAW_TEXT_OPTIONS_NONE,
                        );
                    }
                }
            }
        }
        // 标题条右侧三个按钮：搜索 / 视图 / 更多。悬停时各有一块浅底色。
        if let Some(hot) = self.hot_action {
            let cx = match hot {
                HeadAction::Search => self.search_left() + SEARCH_W / 2.0,
                HeadAction::View => self.view_left() + VIEW_W / 2.0,
                HeadAction::Dots => self.dots_left() + DOTS_W / 2.0,
            };
            let pill = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: cx - 13.0,
                    top: HEADER_H / 2.0 - 13.0,
                    right: cx + 13.0,
                    bottom: HEADER_H / 2.0 + 13.0,
                },
                radiusX: 7.0,
                radiusY: 7.0,
            };
            unsafe {
                dc.FillRoundedRectangle(&pill, &self.brushes.hover);
            }
        }
        // 搜索：放大镜。筛选生效时用正文色，一眼能看出「这一格在过滤」。
        {
            let cx = self.search_left() + SEARCH_W / 2.0;
            let cy = HEADER_H / 2.0;
            let ink = if self.filter.is_empty() {
                &self.brushes.muted
            } else {
                &self.brushes.text
            };
            self.draw_icon(
                gpu,
                &gpu.icon_search,
                2.0 * SEARCH_ICON / 24.0,
                Vector2 { X: cx, Y: cy },
                ink,
                base,
            );
        }
        // 视图切换按钮：图标画的是「点了会变成什么样」——
        // 现在是图标网格就画列表，现在是列表就画网格。
        self.draw_icon(
            gpu,
            if self.list { &gpu.icon_grid } else { &gpu.icon_list },
            2.0 * VIEW_ICON / 24.0,
            Vector2 {
                X: self.view_left() + VIEW_W / 2.0,
                Y: HEADER_H / 2.0,
            },
            &self.brushes.muted,
            base,
        );
        // 右侧「更多」的三颗点。
        self.draw_icon(
            gpu,
            &gpu.icon_dots,
            2.0 * DOTS_ICON / 24.0,
            Vector2 {
                X: self.dots_left() + DOTS_W / 2.0,
                Y: HEADER_H / 2.0,
            },
            &self.brushes.text,
            base,
        );

        if self.rolled || h <= HEADER_H {
            return;
        }

        let body = D2D_RECT_F {
            left: 0.0,
            top: HEADER_H,
            right: w,
            bottom: h,
        };
        unsafe {
            dc.PushAxisAlignedClip(&body, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }
        // 列表视图顶部的列名：点一下按那一列排序。
        if self.head_row_h() > 0.0 {
            let (time_left, size_left, right) = self.list_cols();
            if let Some(hot) = self.head_hot {
                let (left, edge) = match hot {
                    "name" => (self.pad, time_left),
                    "modified" => (time_left, size_left - 4.0),
                    _ => (size_left - 4.0, right),
                };
                let cell = D2D_RECT_F {
                    left,
                    top: HEADER_H + 2.0,
                    right: edge,
                    bottom: HEADER_H + LIST_HEAD_H - 2.0,
                };
                unsafe {
                    dc.FillRectangle(&cell, &self.brushes.hover);
                }
            }
            unsafe {
                if let Some(layout) = &self.head_name {
                    dc.DrawTextLayout(
                        Vector2 {
                            X: self.pad + 8.0,
                            Y: HEADER_H,
                        },
                        layout,
                        &self.brushes.muted,
                        D2D1_DRAW_TEXT_OPTIONS_NONE,
                    );
                }
                if let Some(layout) = &self.head_time {
                    dc.DrawTextLayout(
                        Vector2 {
                            X: time_left,
                            Y: HEADER_H,
                        },
                        layout,
                        &self.brushes.muted,
                        D2D1_DRAW_TEXT_OPTIONS_NONE,
                    );
                }
                if let Some(layout) = &self.head_size {
                    dc.DrawTextLayout(
                        Vector2 {
                            X: size_left,
                            Y: HEADER_H,
                        },
                        layout,
                        &self.brushes.muted,
                        D2D1_DRAW_TEXT_OPTIONS_NONE,
                    );
                }
                let line = D2D_RECT_F {
                    left: 0.0,
                    top: HEADER_H + LIST_HEAD_H - 1.0,
                    right: w,
                    bottom: HEADER_H + LIST_HEAD_H,
                };
                dc.FillRectangle(&line, &self.brushes.line);
            }
        }
        // 列表的列名钉在顶上：条目从它下面开始滚，别画到列名上。
        let view_top = HEADER_H + self.head_row_h();
        let view_clipped = self.head_row_h() > 0.0;
        if view_clipped {
            let viewport = D2D_RECT_F {
                left: 0.0,
                top: view_top,
                right: w,
                bottom: h,
            };
            unsafe {
                dc.PushAxisAlignedClip(&viewport, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            }
        }
        if self.shown.is_empty() {
            // 搜索没命中时不说「这里是空的」——目录里其实有东西，只是被筛掉了。
            let (title, hint) = if self.filter.is_empty() {
                (&self.empty_title_layout, &self.empty_layout)
            } else {
                (&self.empty_filter_title, &self.empty_filter_hint)
            };
            if let Some(layout) = title {
                unsafe {
                    dc.DrawTextLayout(
                        Vector2 {
                            X: 18.0,
                            Y: view_top + self.view_h() / 2.0 - 24.0,
                        },
                        layout,
                        &self.brushes.text,
                        D2D1_DRAW_TEXT_OPTIONS_NONE,
                    );
                }
            }
            if let Some(layout) = hint {
                unsafe {
                    dc.DrawTextLayout(
                        Vector2 {
                            X: 18.0,
                            Y: view_top + self.view_h() / 2.0,
                        },
                        layout,
                        &self.brushes.muted,
                        D2D1_DRAW_TEXT_OPTIONS_NONE,
                    );
                }
            }
        } else {
            for position in 0..self.shown.len() {
                let Some(item) = self.shown_item(position) else {
                    continue;
                };
                let (tx, ty, tw, th) = self.item_rect(position);
                let head_bottom = HEADER_H + self.head_row_h();
                if ty + th < head_bottom || ty > h {
                    continue;
                }
                let clip = D2D_RECT_F {
                    left: tx,
                    top: ty,
                    right: tx + tw,
                    bottom: ty + th,
                };
                unsafe {
                    dc.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                }
                let picked = self.is_picked(&item.path);
                if self.hover == Some(position) || picked {
                    let highlight = D2D1_ROUNDED_RECT {
                        rect: clip,
                        // 列表是一整行，圆角小一点更像列表项。
                        radiusX: if self.list { 6.0 } else { TILE_RADIUS },
                        radiusY: if self.list { 6.0 } else { TILE_RADIUS },
                    };
                    // 选中比悬停深一档；两者叠加时按选中画。
                    let brush = if picked {
                        &self.brushes.pick
                    } else {
                        &self.brushes.hover
                    };
                    unsafe {
                        dc.FillRoundedRectangle(&highlight, brush);
                        if picked {
                            dc.DrawRoundedRectangle(&highlight, &self.brushes.gesture_line, 1.5, None);
                        }
                    }
                }
                // 网格：图标居中在上、名字在下；列表：图标在左、名字在右并垂直居中。
                let (icon_left, icon_top, icon_size, name_x, name_y) = if self.list {
                    let size = self.list_icon;
                    (
                        tx + 8.0,
                        ty + ((th - size) / 2.0).max(0.0),
                        size,
                        tx + 8.0 + size + 8.0,
                        // 排版框就是这一行的高度，段落居中会自己把字摆在中间。
                        ty,
                    )
                } else {
                    (
                        tx + (tw - self.icon_size) / 2.0,
                        ty + NAME_TOP_PAD,
                        self.icon_size,
                        tx + 3.0,
                        ty + NAME_TOP_PAD + self.icon_size + 4.0,
                    )
                };
                if let Some(icon) = &item.icon {
                    let dest = D2D_RECT_F {
                        left: icon_left,
                        top: icon_top,
                        right: icon_left + icon_size,
                        bottom: icon_top + icon_size,
                    };
                    unsafe {
                        dc.DrawBitmap(icon, Some(&dest), 1.0, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
                    }
                } else {
                    // 图标还没抽出来：画一个圆角轮廓占位。
                    let placeholder = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: icon_left + 2.0,
                            top: icon_top + 1.0,
                            right: icon_left + icon_size - 2.0,
                            bottom: icon_top + icon_size - 3.0,
                        },
                        radiusX: 3.0,
                        radiusY: 3.0,
                    };
                    unsafe {
                        dc.DrawRoundedRectangle(&placeholder, &self.brushes.muted, 1.1, None);
                    }
                }
                if let Some(layout) = &item.layout {
                    unsafe {
                        dc.DrawTextLayout(
                            Vector2 { X: name_x, Y: name_y },
                            layout,
                            &self.brushes.text,
                            D2D1_DRAW_TEXT_OPTIONS_NONE,
                        );
                    }
                }
                // 列表视图右侧两列：时间、大小，右对齐。
                if self.list {
                    if let Some(format) = &self.meta_format {
                        let (time_left, size_left, right) = self.list_cols();
                        unsafe {
                            if !item.time_text.is_empty() {
                                let rect = D2D_RECT_F {
                                    left: time_left,
                                    top: ty,
                                    right: size_left - 10.0,
                                    bottom: ty + th,
                                };
                                dc.DrawText(
                                    &item.time_text,
                                    format,
                                    &rect,
                                    &self.brushes.muted,
                                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                                    DWRITE_MEASURING_MODE_NATURAL,
                                );
                            }
                            if !item.size_text.is_empty() {
                                let rect = D2D_RECT_F {
                                    left: size_left,
                                    top: ty,
                                    right,
                                    bottom: ty + th,
                                };
                                dc.DrawText(
                                    &item.size_text,
                                    format,
                                    &rect,
                                    &self.brushes.muted,
                                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                                    DWRITE_MEASURING_MODE_NATURAL,
                                );
                            }
                        }
                    }
                }
                unsafe {
                    dc.PopAxisAlignedClip();
                }
            }
        }
        // 框选：半透明底 + 细边，和系统的一样。
        if let Some(band) = &self.band {
            let (left, top, right, bottom) = band.rect();
            let box_rect = D2D_RECT_F {
                left,
                top,
                right,
                bottom,
            };
            unsafe {
                dc.FillRectangle(&box_rect, &self.brushes.hover);
                dc.DrawRectangle(&box_rect, &self.brushes.gesture_line, 1.0, None);
            }
        }
        if view_clipped {
            unsafe {
                dc.PopAxisAlignedClip();
            }
        }
        unsafe {
            dc.PopAxisAlignedClip();
        }

        // 滚动条：网页版是 6px 宽、半透明的 thumb，这里照画。
        let max = self.max_scroll();
        if max > 0.0 {
            let view_h = self.view_h();
            let content = view_h + max;
            let thumb_h = (view_h * (view_h / content)).clamp(24.0, view_h);
            let travel = view_h - thumb_h;
            let top = HEADER_H + self.head_row_h() + (self.scroll / max) * travel;
            let thumb = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: w - 8.0,
                    top,
                    right: w - 2.0,
                    bottom: top + thumb_h,
                },
                radiusX: 3.0,
                radiusY: 3.0,
            };
            unsafe {
                dc.FillRoundedRectangle(&thumb, &self.brushes.scroll);
            }
        }

        // 右键手势：轨迹压在内容上面，方向提示跟着光标走。
        if let Some(gesture) = &self.gesture {
            if gesture.recognized && self.gestures.show_trail {
                if !gesture.points.is_empty() {
                    if let Ok(path) = gesture_path(&gpu.factory, &gesture.points) {
                        unsafe {
                            dc.DrawGeometry(&path, &self.brushes.gesture_glow, 9.0, &gpu.stroke);
                            dc.DrawGeometry(&path, &self.brushes.gesture_line, 3.0, &gpu.stroke);
                        }
                    }
                }
                let (layout, text_w) = if gesture.back {
                    (&self.gesture_back_layout, self.gesture_back_w)
                } else {
                    (&self.gesture_forward_layout, self.gesture_forward_w)
                };
                if let Some(layout) = layout {
                    let box_w = text_w + 20.0;
                    let box_h = 24.0;
                    // 贴着光标放，但别跑出卡片。
                    let left = (gesture.last_x + 18.0).min(w - box_w - 8.0).max(8.0);
                    let top = (gesture.last_y + 16.0).min(h - box_h - 8.0).max(8.0);
                    let label = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left,
                            top,
                            right: left + box_w,
                            bottom: top + box_h,
                        },
                        radiusX: 7.0,
                        radiusY: 7.0,
                    };
                    unsafe {
                        dc.FillRoundedRectangle(&label, &self.brushes.label_bg);
                    }
                    let available = if gesture.back {
                        self.back_count
                    } else {
                        self.forward_count
                    };
                    // 到头了就把提示画淡一档，和网页版一样。
                    let brush = if available > 0 {
                        &self.brushes.label_text
                    } else {
                        &self.brushes.label_dim
                    };
                    unsafe {
                        dc.DrawTextLayout(
                            Vector2 {
                                X: left + 10.0,
                                Y: top,
                            },
                            layout,
                            brush,
                            D2D1_DRAW_TEXT_OPTIONS_NONE,
                        );
                    }
                }
            }
        }
        // 底部短提示（拖入失败 / 整理结果）：压在内容上面，几秒后自己消失。
        if let Some(toast) = &self.toast {
            let box_w = (toast.text_w + 24.0).min(w - 16.0);
            let box_h = 28.0;
            let left = ((w - box_w) / 2.0).max(8.0);
            let top = (h - box_h - 14.0).max(8.0);
            let pill = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left,
                    top,
                    right: left + box_w,
                    bottom: top + box_h,
                },
                radiusX: 8.0,
                radiusY: 8.0,
            };
            unsafe {
                dc.FillRoundedRectangle(&pill, &self.brushes.label_bg);
                dc.DrawTextLayout(
                    Vector2 {
                        X: left + 12.0,
                        Y: top,
                    },
                    &toast.layout,
                    &self.brushes.label_text,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
            }
        }
    }
}

struct LayoutConsts {
    logical_w: f32,
    logical_h: f32,
    cell_w: f32,
    cell_h: f32,
    gap: f32,
    pad: f32,
    icon_size: f32,
    name_size: f32,
    list_row_h: f32,
    list_icon: f32,
}

impl LayoutConsts {
    fn for_frame(frame: &Frame) -> Self {
        Self::for_logical(frame.zoom, frame.rect[2] as f32, frame.rect[3] as f32)
    }

    fn for_logical(zoom: u32, logical_w: f32, logical_h: f32) -> Self {
        let z = (zoom.max(100) as f32) / 100.0;
        let round = |value: f32| value.round();
        Self {
            logical_w,
            logical_h,
            cell_w: round(CELL_W * z).max(44.0),
            cell_h: round(CELL_H * z).max(44.0),
            gap: round(CELL_GAP * z).max(4.0),
            pad: round(CELL_PAD * z).max(4.0),
            icon_size: round(ICON_BASE * z).max(16.0),
            name_size: round(11.0 * z).max(10.0),
            list_row_h: round(LIST_ROW_H * z).max(20.0),
            list_icon: round(LIST_ICON * z).max(12.0),
        }
    }
}

fn safe(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        fallback
    }
}

fn header_px(scale: f32) -> u32 {
    (HEADER_H * scale).round().max(1.0) as u32
}

// ---------- 图标 ----------

fn load_icon(gpu: &Gpu, dc: &ID2D1DeviceContext, file: &std::path::Path) -> Option<ID2D1Bitmap1> {
    let wide: Vec<u16> = file.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    unsafe {
        let decoder = gpu
            .wic
            .CreateDecoderFromFilename(
                PCWSTR(wide.as_ptr()),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let converter = gpu.wic.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                &frame,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;
        dc.CreateBitmapFromWicBitmap(&converter, None).ok()
    }
}

// ---------- 小工具 ----------

fn make_layout(
    dwrite: &IDWriteFactory,
    text: &str,
    format: &IDWriteTextFormat,
    width: f32,
    height: f32,
) -> Option<IDWriteTextLayout> {
    let wide: Vec<u16> = text.encode_utf16().collect();
    unsafe { dwrite.CreateTextLayout(&wide, format, width, height) }.ok()
}

/// 列表里的小字格式：`trailing` 是右对齐（时间 / 大小两列），否则左对齐（列名）。
fn make_meta_format(dwrite: &IDWriteFactory, size: f32, trailing: bool) -> Option<IDWriteTextFormat> {
    let format = unsafe {
        dwrite.CreateTextFormat(
            w!("Segoe UI Variable Text"),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("zh-CN"),
        )
    }
    .ok()?;
    unsafe {
        let _ = format.SetTextAlignment(if trailing {
            DWRITE_TEXT_ALIGNMENT_TRAILING
        } else {
            DWRITE_TEXT_ALIGNMENT_LEADING
        });
        let _ = format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
    }
    Some(format)
}

/// 布局实际画出来有多宽（带省略号之后），排版面包屑用。
fn layout_width(layout: &IDWriteTextLayout) -> f32 {
    let mut metrics = DWRITE_TEXT_METRICS::default();
    // SAFETY: 布局和调用方在同一个线程上创建、持有。
    unsafe {
        let _ = layout.GetMetrics(&mut metrics);
    }
    metrics.widthIncludingTrailingWhitespace
}

/// 本地时间相对 UTC 的偏移（秒）。时区在渲染层启动时取一次就够，
/// 会话中途换时区 / 跨夏令时这种边缘情况不值得每次绘制都查一遍系统。
fn local_offset_secs() -> i64 {
    unsafe {
        let mut zone = TIME_ZONE_INFORMATION::default();
        // 1 = 标准时间，2 = 夏令时（windows crate 只导出了 ID_INVALID）。
        let state = GetTimeZoneInformation(&mut zone);
        let mut bias = zone.Bias;
        if state == 2 {
            bias += zone.DaylightBias;
        } else if state == 1 {
            bias += zone.StandardBias;
        }
        // `Bias` 按「UTC = 本地 + Bias」算，单位分钟；本地 = UTC - Bias。
        -(bias as i64) * 60
    }
}

fn this_year_local() -> i32 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|time| time.as_secs() as i64)
        .unwrap_or(0);
    local_parts(secs, local_offset_secs()).0
}

/// Unix 秒 → 本地 (年, 月, 日, 时, 分)，纯算术（Howard Hinnant 的 civil_from_days）。
fn local_parts(secs: i64, offset: i64) -> (i32, u32, u32, u32, u32) {
    let local = secs + offset;
    let days = local.div_euclid(86_400);
    let rest = local.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = (yoe + era * 400 + i64::from(month <= 2)) as i32;
    (
        year,
        month,
        day,
        (rest / 3600) as u32,
        ((rest % 3600) / 60) as u32,
    )
}

/// 列表里的修改时间：今年的只写「月-日 时:分」，往年的带上年份。
fn format_time(secs: i64, offset: i64, this_year: i32) -> String {
    if secs <= 0 {
        return String::new();
    }
    let (year, month, day, hour, minute) = local_parts(secs, offset);
    if year == this_year {
        format!("{month:02}-{day:02} {hour:02}:{minute:02}")
    } else {
        format!("{year}-{month:02}-{day:02}")
    }
}

/// 列表里的大小：和资源管理器一样用 KB / MB / GB，只有超过 1 MB 才带小数。
fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let value = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if value < KB * KB {
        format!("{:.0} KB", value / KB)
    } else if value < KB * KB * KB {
        format!("{:.1} MB", value / (KB * KB))
    } else {
        format!("{:.1} GB", value / (KB * KB * KB))
    }
}

fn rgb(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

fn solid(dc: &ID2D1DeviceContext, color: D2D1_COLOR_F) -> Result<ID2D1SolidColorBrush> {
    unsafe { dc.CreateSolidColorBrush(&color, None) }
}

mod gpu;
use gpu::*;
mod interaction;
use interaction::*;
