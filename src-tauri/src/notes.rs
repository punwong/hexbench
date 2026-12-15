use super::launcher_window::{LAUNCHER_RETURN, hide_launcher, launcher_appearance, reveal_launcher};
use super::*;

// ---------- 收藏（笔记） ----------

/// 配置里留空就是默认目录；每次调用顺手把目录建好。
fn notes_root(state: &AppState) -> Result<PathBuf, String> {
    let folder = state
        .shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .config
        .notes
        .folder
        .clone();
    hexbench_core::notes::resolve_root(&folder)
}

/// 在主线程上跑一段代码并把结果带回来。`force_foreground` 必须在窗口自己的
/// 线程上调用（跨线程 `SetFocus` 会互相等），所以发送时用它排队。
fn on_main_thread<T: Send + 'static>(
    app: &AppHandle,
    task: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    let (sender, receiver) = std::sync::mpsc::channel();
    app.run_on_main_thread(move || {
        let _ = sender.send(task());
    })
    .map_err(|error| error.to_string())?;
    receiver
        .recv_timeout(Duration::from_secs(3))
        .map_err(|_| "主线程没有响应".to_string())
}

/// 把收起来的呼出面板恢复出来（发送失败时用，避免用户以为面板丢了）。
fn reshow_launcher(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("launcher") {
        reveal_launcher(&window, launcher_appearance(app));
    }
}

/// 收藏变化广播。
///
/// `id` 是变化后的笔记（删除时是被删掉的那条），窗口据此决定要不要重读；
/// `source` 是写进磁盘的便签窗口标签 —— 自己保存不该再收一遍自己的回声，
/// 否则正在输入的正文会被重读覆盖、撤销记录也会被清掉。
#[derive(Clone, Serialize)]
struct NotesChanged {
    id: Option<String>,
    source: Option<String>,
}

#[tauri::command(async)]
pub(super) fn notes_list(
    state: State<'_, AppState>,
) -> Result<Vec<hexbench_core::notes::NoteSummary>, String> {
    let root = notes_root(&state)?;
    hexbench_core::notes::list(&root)
}

#[tauri::command(async)]
pub(super) fn notes_read(
    id: String,
    state: State<'_, AppState>,
) -> Result<hexbench_core::notes::NoteFile, String> {
    let root = notes_root(&state)?;
    hexbench_core::notes::read(&root, &id)
}

// 一个目录可同时由面板和多个钉住的窗口编辑，检查版本和落盘必须在同一临界区。
static NOTE_WRITES: Mutex<()> = Mutex::new(());

#[tauri::command(async)]
pub(super) fn notes_create(
    title: Option<String>,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<hexbench_core::notes::NoteSummary, String> {
    let _guard = NOTE_WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let root = notes_root(&state)?;
    let note = hexbench_core::notes::create(&root, title.as_deref())?;
    let _ = app.emit(
        "notes-changed",
        NotesChanged {
            id: Some(note.id.clone()),
            source: None,
        },
    );
    Ok(note)
}

#[tauri::command(async)]
pub(super) fn notes_save(
    id: String,
    title: String,
    body: String,
    expected_body: String,
    source: Option<String>,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<hexbench_core::notes::NoteSummary, String> {
    let _guard = NOTE_WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let root = notes_root(&state)?;
    if hexbench_core::notes::read(&root, &id)?.body != expected_body {
        return Err("便签已在别处修改。请复制当前草稿后重新打开，避免覆盖另一份内容".into());
    }
    let note = hexbench_core::notes::save(&root, &id, &title, &body)?;
    // 标题变了文件会改名：钉住的便签要跟着改 id，否则下一次自动保存
    // 会写到旧文件名上（文件已经不在，保存失败）。
    if note.id != id {
        let _ = rename_pin_id(&app, &id, &note.id);
    }
    let _ = app.emit(
        "notes-changed",
        NotesChanged {
            id: Some(note.id.clone()),
            source,
        },
    );
    Ok(note)
}

#[tauri::command(async)]
pub(super) fn notes_delete(id: String, state: State<'_, AppState>, app: AppHandle) -> Result<(), String> {
    let _guard = NOTE_WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let root = notes_root(&state)?;
    if note_pins(&app).iter().any(|pin| pin.id == id) {
        return Err("请先关闭桌面上这条便签，保存草稿后再删除".into());
    }
    hexbench_core::notes::delete(&root, &id)?;
    let _ = app.emit(
        "notes-changed",
        NotesChanged {
            id: Some(id),
            source: None,
        },
    );
    Ok(())
}

#[tauri::command(async)]
pub(super) fn notes_prepare_images(
    paths: Vec<String>,
    state: State<'_, AppState>,
) -> Result<Vec<String>, String> {
    let _guard = NOTE_WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let root = notes_root(&state)?;
    let sources: Vec<_> = paths.into_iter().map(PathBuf::from).collect();
    let (refs, skipped) = hexbench_core::notes::prepare_images(&root, &sources)?;
    log::info!("notes: prepared {} image(s), skipped {skipped}", refs.len());
    Ok(refs)
}

#[tauri::command(async)]
pub(super) fn notes_import_images(
    note_id: Option<String>,
    paths: Vec<String>,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<hexbench_core::notes::ImportOutcome, String> {
    let _guard = NOTE_WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let root = notes_root(&state)?;
    let sources: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
    let outcome = hexbench_core::notes::import_images(&root, note_id.as_deref(), &sources)?;
    log::info!(
        "notes: imported {} image(s), skipped {} into {}",
        outcome.imported,
        outcome.skipped,
        outcome.note.id
    );
    let _ = app.emit(
        "notes-changed",
        NotesChanged {
            id: Some(outcome.note.id.clone()),
            source: None,
        },
    );
    Ok(outcome)
}

/// 把一条笔记引用的图片全部放进剪贴板（文件列表，资源管理器 / 聊天工具都能贴）。
#[tauri::command(async)]
pub(super) fn notes_copy_images(id: String, state: State<'_, AppState>) -> Result<usize, String> {
    let root = notes_root(&state)?;
    let paths = hexbench_core::notes::image_paths(&root, &id)?;
    if paths.is_empty() {
        return Err("这条便签里没有图片".to_string());
    }
    hexbench_core::shell_ops::clipboard_set_files(&paths, false)?;
    Ok(paths.len())
}

/// 面板刷新图钉状态用：只回 id，不重新扫分类（自动保存会频繁触发这个）。
#[tauri::command]
pub(super) fn notes_pinned(app: AppHandle) -> Vec<String> {
    note_pins(&app).into_iter().map(|pin| pin.id).collect()
}

/// 便签里的链接交给系统浏览器：点在预览里不该把便签窗口本身导航走。
#[tauri::command]
pub(super) fn open_url(url: String) -> Result<(), String> {
    // 只放行网页和邮件链接：笔记是会同步的，同步来的恶意内容不该靠
    // `ms-settings:` / `steam:` 这类已注册协议把本机程序拉起来。
    let lower = url.trim().to_ascii_lowercase();
    let allowed = ["http://", "https://", "mailto:"]
        .iter()
        .any(|prefix| lower.starts_with(prefix));
    if !allowed {
        log::warn!("open_url: 拒绝非网页协议: {url}");
        return Err("只支持 http / https / mailto 链接".to_string());
    }
    hexbench_core::sys::open_url(&url)
}

#[tauri::command(async)]
pub(super) fn notes_folder(state: State<'_, AppState>) -> Result<String, String> {
    let root = notes_root(&state)?;
    Ok(root.to_string_lossy().to_string())
}

/// 默认收藏目录，和配置里写没写自定义目录无关。设置页拿它显示「留空时用哪个」，
/// 不用在读配置的路径上跟防抖保存抢时间。
#[tauri::command(async)]
pub(super) fn notes_default_folder() -> Result<String, String> {
    hexbench_core::notes::default_root().map(|root| root.to_string_lossy().to_string())
}

#[tauri::command(async)]
pub(super) fn notes_open_folder(state: State<'_, AppState>) -> Result<(), String> {
    let root = notes_root(&state)?;
    hexbench_core::sys::open_path(&root)
}

#[tauri::command(async)]
pub(super) fn notes_delete_selected(
    folder: String,
    ids: Vec<String>,
    state: State<'_, AppState>,
    app: AppHandle,
) -> Result<usize, String> {
    let _guard = NOTE_WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let root = notes_root(&state)?;
    if root != Path::new(&folder) {
        return Err("便签目录已变化，请重新选择".into());
    }
    if note_pins(&app).iter().any(|pin| ids.contains(&pin.id)) {
        return Err("请选择未钉住的便签，或先关闭对应桌面窗口".into());
    }
    let count = hexbench_core::notes::delete_selected(&root, &ids)?;
    let _ = app.emit(
        "notes-changed",
        NotesChanged {
            id: None,
            source: None,
        },
    );
    Ok(count)
}

// ---------- 便签：钉在桌面上的笔记窗口 ----------

pub(super) const NOTE_LABEL_PREFIX: &str = "note-";
static NEXT_NOTE_NUMBER: AtomicU64 = AtomicU64::new(1);
const NOTE_DEFAULT_W: u32 = 340;
const NOTE_DEFAULT_H: u32 = 380;
const NOTE_MIN_W: f64 = 220.0;
const NOTE_MIN_H: f64 = 160.0;
const NOTE_MAX_W: u32 = 2400;
const NOTE_MAX_H: u32 = 1800;
/// 收起后只剩顶栏：note.html 里 `.note` 的上下边框 + 36px 顶栏。
const NOTE_HEADER_H: f64 = 38.0;

/// 收起高度按当前缩放算成物理像素（配置里存的是物理像素）。
fn note_header_px(window: &tauri::WebviewWindow) -> u32 {
    let scale = window.scale_factor().unwrap_or(1.0);
    (NOTE_HEADER_H * scale).round() as u32
}

/// 自定义协议的路径是百分号编码的：图片文件名里有中文 / 空格时先还原。
pub(super) fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok();
            if let Some(byte) = hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                out.push(byte);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn note_pins(app: &AppHandle) -> Vec<NotePin> {
    app.state::<AppState>()
        .shared
        .lock()
        .unwrap()
        .config
        .notes
        .pinned
        .clone()
}

/// 笔记改名（文件换名）时，把钉住它的便签指向新文件名。
fn rename_pin_id(app: &AppHandle, old_id: &str, new_id: &str) -> Result<(), String> {
    let state = app.state::<AppState>();
    {
        let mut shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut changed = false;
        for pin in &mut shared.config.notes.pinned {
            if pin.id == old_id {
                pin.id = new_id.to_string();
                changed = true;
            }
        }
        if !changed {
            return Ok(());
        }
    }
    state.persist_current().map_err(|error| error.to_string())
}

/// 取消某个标签的钉住：只改配置，窗口由调用方关。
fn unpin_label(app: &AppHandle, label: &str) -> Option<String> {
    let removed = {
        let state = app.state::<AppState>();
        let mut shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let index = shared
            .config
            .notes
            .pinned
            .iter()
            .position(|pin| pin.label == label)?;
        let pin = shared.config.notes.pinned.remove(index);
        shared.pending_note_closes.remove(label);
        drop(shared);
        if let Err(error) = state.persist_current() {
            log::warn!("note: save pins after unpin failed: {error}");
        }
        pin
    };
    Some(removed.id)
}

/// 本次运行中不复用关闭过的标签，避免旧窗口的延迟事件命中新窗口。
fn next_note_label(pins: &[NotePin]) -> String {
    loop {
        let index = NEXT_NOTE_NUMBER.fetch_add(1, Ordering::Relaxed);
        let label = format!("{NOTE_LABEL_PREFIX}{index}");
        if !pins.iter().any(|pin| pin.label == label) {
            return label;
        }
    }
}

/// 钉住的矩形：尺寸夹到合理范围，位置拉回可见的工作区（拔掉副屏、
/// 分辨率改了以后，别让便签落在屏幕外面找不回来）。
fn note_rect(pin: &NotePin) -> (i32, i32, u32, u32) {
    let w = pin.w.clamp(NOTE_MIN_W as u32, NOTE_MAX_W);
    let h = pin.h.clamp(NOTE_MIN_H as u32, NOTE_MAX_H);
    let (x, y) = hexbench_core::sys::clamp_to_work_area(pin.x, pin.y, w as i32, h as i32);
    (x, y, w, h)
}

type Rect = (i32, i32, u32, u32);

fn overlap_pixels((ax, ay, aw, ah): Rect, (bx, by, bw, bh): Rect) -> i64 {
    let length = |a: i32, w: u32, b: i32, v: u32| {
        let end = (i64::from(a) + i64::from(w)).min(i64::from(b) + i64::from(v));
        (end - i64::from(a.max(b))).max(0)
    };
    length(ax, aw, bx, bw) * length(ay, ah, by, bh)
}

/// 窗口查询在锁外完成，选位置时用最新的钉住列表，包含还在建窗的便签。
struct PinPlacement {
    cursor: (i32, i32),
    work_area: Option<(i32, i32, i32, i32)>,
    panel: Option<Rect>,
}

impl PinPlacement {
    fn capture(app: &AppHandle) -> Self {
        let cursor = hexbench_core::sys::cursor_pos().unwrap_or((240, 160));
        let panel = app.get_webview_window("launcher").and_then(|window| {
            if !panel_visible(&window)? {
                return None;
            }
            let position = window.outer_position().ok()?;
            let size = window.outer_size().ok()?;
            Some((position.x, position.y, size.width, size.height))
        });
        Self {
            cursor,
            work_area: hexbench_core::sys::work_area_at(cursor.0, cursor.1),
            panel,
        }
    }

    fn choose(&self, pins: &[NotePin]) -> (i32, i32) {
        let (w, h) = (NOTE_DEFAULT_W as i32, NOTE_DEFAULT_H as i32);
        let preferred = (self.cursor.0 + 40, self.cursor.1 + 40);
        let Some((left, top, right, bottom)) = self.work_area else {
            return preferred;
        };
        // work_area_at 返回的是工作区四条边。副屏可以有负坐标。
        let xmax = (right - w).max(left);
        let ymax = (bottom - h).max(top);
        let mut choices = vec![preferred];
        let mut around = |(x, y, width, height): Rect| {
            choices.extend([
                (x.saturating_add_unsigned(width).saturating_add(16), y),
                (x.saturating_sub(w + 16), y),
                (x, y.saturating_add_unsigned(height).saturating_add(16)),
                (x, y.saturating_sub(h + 16)),
            ]);
        };
        if let Some(panel) = self.panel {
            around(panel);
        }
        for pin in pins {
            around((pin.x, pin.y, pin.w, pin.h));
        }
        choices.extend([(left, top), (xmax, top), (left, ymax), (xmax, ymax)]);
        // 空间不足时尽量露出原有标题栏，已钉住的窗口不移动。
        for pin in pins {
            choices.push((pin.x.saturating_add(40), pin.y.saturating_add(40)));
        }
        choices
            .into_iter()
            .map(|(x, y)| (x.clamp(left, xmax), y.clamp(top, ymax)))
            .min_by_key(|&(x, y)| {
                let rect = (x, y, NOTE_DEFAULT_W, NOTE_DEFAULT_H);
                let panel = self.panel.map_or(0, |p| overlap_pixels(rect, p));
                let same = pins.iter().any(|p| (p.x, p.y) == (x, y));
                let covered: i64 = pins
                    .iter()
                    .map(|p| overlap_pixels(rect, (p.x, p.y, p.w, p.h)))
                    .sum();
                (panel, same, covered)
            })
            .unwrap_or(preferred)
    }
}

/// Preserve the live editor draft. The renderer stages the images and serializes
/// its normal save rather than appending directly to a file from the OLE thread.
pub(super) fn deliver_drop(app: &AppHandle, label: &str, paths: &[PathBuf]) -> bool {
    if paths.is_empty() || !label.starts_with(NOTE_LABEL_PREFIX) {
        return false;
    }
    // A drag may have crossed the launcher on the way to this note.
    DRAG_CANCELLED.store(true, Ordering::SeqCst);
    let paths: Vec<_> = paths.iter().map(|path| path.to_string_lossy()).collect();
    match app.emit_to(
        label,
        "note-dropped",
        serde_json::json!({ "label": label, "paths": paths }),
    ) {
        Ok(()) => {
            log::info!("note-dropped: {label} received {} item(s)", paths.len());
            true
        }
        Err(error) => {
            log::warn!("note-dropped: {label} dispatch failed: {error}");
            false
        }
    }
}

/// During OLE drag-and-drop use the non-blocking Z-order query. A note on top
/// of the launcher owns the drop even when both client rectangles contain it.
pub(super) fn note_at(app: &AppHandle, x: i32, y: i32) -> Option<String> {
    let top = hexbench_core::sys::top_window_at(x, y)? as isize;
    app.webview_windows().into_iter().find_map(|(label, window)| {
        (label.starts_with(NOTE_LABEL_PREFIX) && window.hwnd().is_ok_and(|h| h.0 as isize == top))
            .then_some(label)
    })
}

fn attach_note_drop(window: &tauri::WebviewWindow, raw: isize) {
    use hexbench_core::drop_target::{self, DropEvent};
    let alive = Arc::new(AtomicBool::new(true));
    let life = alive.clone();
    window.on_window_event(move |event| {
        if matches!(event, WindowEvent::Destroyed) {
            life.store(false, Ordering::Release);
            drop_target::detach(raw);
        }
    });
    let label = window.label().to_string();
    let app = window.app_handle().clone();
    let life = alive.clone();
    let owner = label.clone();
    // Pinned windows are built on workers, but OLE needs the UI message pump.
    if let Err(error) = window.run_on_main_thread(move || {
        if !life.load(Ordering::Acquire) {
            return;
        }
        let target = owner.clone();
        let result = drop_target::attach(
            raw,
            Box::new(move |event| {
                match event {
                    DropEvent::Enter { paths, .. } => {
                        log::info!("note: drag entered {target} with {} item(s)", paths.len());
                    }
                    DropEvent::Drop { paths, .. } => {
                        if !deliver_drop(&app, &target, &paths) {
                            return Some(0);
                        }
                    }
                    DropEvent::Over { .. } | DropEvent::Leave => {}
                }
                Some(1) // DROPEFFECT_COPY, even if Shift is held. Never move the source.
            }),
        );
        match result {
            Ok(()) => log::info!("note: drop target registered {owner}"),
            Err(error) => log::warn!("note: registration failed {owner}: {error}"),
        }
    }) {
        log::warn!("note: cannot schedule drop registration: {error}");
    }

    // WebView2's child HWNDs can appear after the top-level window.
    let handle = window.app_handle().clone();
    thread::spawn(move || {
        for delay in [250, 750, 1500] {
            thread::sleep(Duration::from_millis(delay));
            if !alive.load(Ordering::Acquire) {
                break;
            }
            let life = alive.clone();
            let owner = label.clone();
            if handle
                .run_on_main_thread(move || {
                    if !life.load(Ordering::Acquire) {
                        return;
                    }
                    if let Err(error) = drop_target::attach_more(raw) {
                        log::warn!("note: drop target re-scan failed {owner}: {error}");
                    }
                })
                .is_err()
            {
                break;
            }
        }
    });
}

/// 建一个便签窗口（先藏着，页面画好了自己叫 `note_ready` 显示）。
fn build_note_window(app: &AppHandle, pin: &NotePin) -> Result<tauri::WebviewWindow, String> {
    let (x, y, w, h) = note_rect(pin);
    let window = WebviewWindowBuilder::new(app, &pin.label, WebviewUrl::App("note.html".into()))
        .title("HexBench 便签")
        // One OLE owner for the window and its WebView2 children.
        .disable_drag_drop_handler()
        .additional_browser_args(WEBVIEW_ARGS)
        .inner_size(w as f64, h as f64)
        .min_inner_size(NOTE_MIN_W, NOTE_MIN_H)
        .decorations(false)
        .resizable(!pin.rolled)
        .zoom_hotkeys_enabled(false)
        .transparent(false)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .visible(false)
        .build()
        .map_err(|error| format!("打开便签失败：{error}"))?;
    // 恢复或创建窗口期间，面板可能已经取消了尚未注册的窗口。
    if !note_pins(app).iter().any(|current| current.label == pin.label) {
        let _ = window.destroy();
        return Err("便签已取消钉住".into());
    }
    // 配置里存的是物理像素，builder 的 inner_size 收的是逻辑尺寸：缩放不是
    // 100% 的机器上会差一截，这里按物理像素再摆一次（窗口还藏着，看不到跳）。
    let height = if pin.rolled { note_header_px(&window) } else { h };
    if pin.rolled {
        let _ = window.set_min_size(Some(PhysicalSize::new(NOTE_MIN_W as u32, height)));
    }
    let _ = window.set_position(PhysicalPosition::new(x, y));
    let _ = window.set_size(PhysicalSize::new(w, height));
    if let Ok(hwnd) = window.hwnd() {
        hexbench_core::sys::round_window_corners(hwnd.0 as isize);
        attach_note_drop(&window, hwnd.0 as isize);
    }
    // 页面万一没跑起来（打包漏文件之类），两秒后也要让窗口露出来，
    // 否则用户只看到「点了钉子，什么都没发生」。
    let probe = window.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(2));
        if let Ok(hwnd) = probe.hwnd() {
            if !hexbench_core::sys::window_visible(hwnd.0 as isize) {
                hexbench_core::sys::show_window_no_activate(hwnd.0 as isize);
            }
        }
    });
    Ok(window)
}

/// 启动时把上次钉住的便签重新摆出来。桌面上的窗口全在后台线程建，
/// 不拖慢启动；文件已经没了的钉子直接清掉。
pub(super) fn restore_note_pins(app: AppHandle) {
    let pins = note_pins(&app);
    for pin in &pins {
        if let Some(index) = pin
            .label
            .strip_prefix(NOTE_LABEL_PREFIX)
            .and_then(|s| s.parse::<u64>().ok())
        {
            NEXT_NOTE_NUMBER.fetch_max(index.saturating_add(1), Ordering::Relaxed);
        }
    }
    if pins.is_empty() {
        return;
    }
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(500));
        let root = match notes_root(&app.state::<AppState>()) {
            Ok(root) => root,
            Err(error) => {
                log::warn!("note: restore skipped: {error}");
                return;
            }
        };
        for original in pins {
            let Some(pin) = note_pins(&app).into_iter().find(|p| p.label == original.label) else {
                continue;
            };
            if hexbench_core::notes::resolve_note(&root, &pin.id).is_err() {
                log::info!("note: {} is gone, dropping pin {}", pin.id, pin.label);
                unpin_label(&app, &pin.label);
                continue;
            }
            if let Err(error) = build_note_window(&app, &pin) {
                log::warn!("note: restore {} failed: {error}", pin.label);
                unpin_label(&app, &pin.label);
            }
        }
    });
}

/// 便签页面加载完读一次：标签 → 当前笔记。改名之后页面靠它重新对上 id。
#[tauri::command(async)]
pub(super) fn note_state(
    window: tauri::WebviewWindow,
    app: AppHandle,
) -> Result<hexbench_core::notes::NoteFile, String> {
    let label = window.label().to_string();
    let pin = note_pins(&app)
        .into_iter()
        .find(|pin| pin.label == label)
        .ok_or_else(|| "这条便签已经取消了".to_string())?;
    let root = notes_root(&app.state::<AppState>())?;
    hexbench_core::notes::read(&root, &pin.id)
}

/// 页面画好了：显示窗口，但不抢焦点（钉的时候用户多半还在面板上打字）。
#[tauri::command]
pub(super) fn note_ready(window: tauri::WebviewWindow) {
    if !window.label().starts_with(NOTE_LABEL_PREFIX) {
        return;
    }
    if let Ok(hwnd) = window.hwnd() {
        hexbench_core::sys::show_window_no_activate(hwnd.0 as isize);
    }
}

/// 钉住一条笔记。已经钉着就把它拿到前面来，不再建第二个窗口。
#[tauri::command]
pub(super) async fn notes_pin(id: String, app: AppHandle) -> Result<NotePin, String> {
    tauri::async_runtime::spawn_blocking(move || pin_note(&app, id))
        .await
        .map_err(|error| error.to_string())?
}

fn pin_note(app: &AppHandle, id: String) -> Result<NotePin, String> {
    let state = app.state::<AppState>();
    let root = notes_root(&state)?;
    hexbench_core::notes::read(&root, &id)?;
    if let Some(existing) = note_pins(app).into_iter().find(|pin| pin.id == id) {
        if let Some(window) = app.get_webview_window(&existing.label) {
            let _ = window.show();
        }
        return Ok(existing);
    }

    // 查询窗口位置和创建 WebView 都可能等待主线程，不能在配置锁内做。
    let placement = PinPlacement::capture(app);
    let (_, saved) = state.update_settings(|current| {
        if current.notes.pinned.iter().any(|pin| pin.id == id) {
            return Err("这条便签正在钉住".to_string());
        }
        let (x, y) = placement.choose(&current.notes.pinned);
        let mut next = current.clone();
        next.notes.pinned.push(NotePin {
            id,
            label: next_note_label(&current.notes.pinned),
            x,
            y,
            w: NOTE_DEFAULT_W,
            h: NOTE_DEFAULT_H,
            rolled: false,
        });
        Ok(next)
    })?;
    let pin = saved
        .notes
        .pinned
        .into_iter()
        .next_back()
        .ok_or("便签未写入配置")?;
    log::info!("note: creating {}", pin.label);
    if let Err(error) = build_note_window(app, &pin) {
        unpin_label(app, &pin.label);
        return Err(error);
    }
    log::info!("note: pinned {} as {}", pin.id, pin.label);
    Ok(pin)
}

impl Shared {
    fn queue_note_close(&mut self, label: &str) -> bool {
        if !self.config.notes.pinned.iter().any(|pin| pin.label == label) {
            return false;
        }
        self.pending_note_closes.insert(label.to_owned());
        true
    }

    fn take_note_close(&mut self, label: &str) -> bool {
        self.pending_note_closes.remove(label)
    }
}

/// 窗口建好时 JS 可能还没开始执行。先保留请求，事件只负责唤醒已注册的监听者。
pub(super) fn request_note_close(app: &AppHandle, label: &str) -> Result<(), String> {
    if !label.starts_with(NOTE_LABEL_PREFIX) {
        return Err("无效的便签窗口".into());
    }
    let state = app.state::<AppState>();
    {
        let mut shared = state.shared.lock().unwrap_or_else(|e| e.into_inner());
        if !shared.queue_note_close(label) {
            return Ok(());
        }
    }
    log::info!("note: close requested {label}");
    app.emit_to(
        label,
        "note-close-requested",
        serde_json::json!({ "label": label }),
    )
    .map_err(|e| e.to_string())
}

/// 监听注册完成和收到事件都来取一次。只允许调用窗口取走自己的请求。
#[tauri::command]
pub(super) fn note_take_close(window: tauri::WebviewWindow, state: State<'_, AppState>) -> bool {
    let label = window.label();
    let taken = state
        .shared
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take_note_close(label);
    if taken {
        log::info!("note: close claimed {label}");
    }
    taken
}

/// 面板上取消钉住。
#[tauri::command(async)]
pub(super) fn notes_unpin(id: String, app: AppHandle) -> Result<(), String> {
    for pin in note_pins(&app).into_iter().filter(|pin| pin.id == id) {
        if let Some(window) = app.get_webview_window(&pin.label) {
            request_note_close(&app, window.label())?;
        } else {
            unpin_label(&app, &pin.label);
            let _ = app.emit(
                "notes-changed",
                NotesChanged {
                    id: Some(id.clone()),
                    source: None,
                },
            );
        }
    }
    Ok(())
}

/// 便签窗口上的「取消钉住」。
#[tauri::command]
pub(super) fn note_unpin(window: tauri::WebviewWindow, app: AppHandle, target: String) -> Result<(), String> {
    let label = window.label().to_string();
    if target != label || !label.starts_with(NOTE_LABEL_PREFIX) {
        return Err("取消钉住的窗口不匹配".into());
    }
    let id = unpin_label(&app, &label);
    log::info!("note: unpinned {label}");
    let _ = app.emit("notes-changed", NotesChanged { id, source: None });
    window.destroy().map_err(|error| error.to_string())
}

/// 移动 / 改大小后记下几何（页面那边做了防抖）。
#[tauri::command(async)]
pub(super) fn note_geometry(
    window: tauri::WebviewWindow,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    app: AppHandle,
) -> Result<(), String> {
    let label = window.label().to_string();
    let state = app.state::<AppState>();
    let mut shared = state.shared.lock().unwrap_or_else(|e| e.into_inner());
    let Some(pin) = shared
        .config
        .notes
        .pinned
        .iter_mut()
        .find(|pin| pin.label == label)
    else {
        return Ok(());
    };
    // 收起时窗口只有标题栏高：这时收到的尺寸是「收起后」的，不能拿来覆盖
    // 展开后的高度，只记位置；展开以后 h 会重新报一次。
    let next_w = if pin.rolled { pin.w } else { w };
    let next_h = if pin.rolled { pin.h } else { h };
    if pin.x == x && pin.y == y && pin.w == next_w && pin.h == next_h {
        return Ok(());
    }
    pin.x = x;
    pin.y = y;
    pin.w = next_w;
    pin.h = next_h;
    drop(shared);
    state.persist_current().map_err(|error| error.to_string())
}

/// 便签窗收起到只剩标题栏 / 再展开。
#[tauri::command]
pub(super) fn note_roll(window: tauri::WebviewWindow, rolled: bool, app: AppHandle) -> Result<(), String> {
    let label = window.label().to_string();
    let state = app.state::<AppState>();
    let mut shared = state.shared.lock().unwrap_or_else(|e| e.into_inner());
    let Some(pin) = shared
        .config
        .notes
        .pinned
        .iter_mut()
        .find(|pin| pin.label == label)
    else {
        return Ok(());
    };
    if pin.rolled == rolled {
        return Ok(());
    }
    pin.rolled = rolled;
    let (w, h) = (pin.w, pin.h);
    drop(shared);
    state.persist_current().map_err(|error| error.to_string())?;

    // 收起的高度比最小高度还小，先放宽下限再改尺寸；展开时按相反顺序。
    let header = note_header_px(&window);
    let result = if rolled {
        let _ = window.set_min_size(Some(PhysicalSize::new(NOTE_MIN_W as u32, header)));
        let _ = window.set_resizable(false);
        window
            .set_size(PhysicalSize::new(w, header))
            .map_err(|error| error.to_string())
    } else {
        let _ = window.set_resizable(true);
        let _ = window.set_min_size(Some(PhysicalSize::new(
            NOTE_MIN_W as u32,
            (NOTE_MIN_H * window.scale_factor().unwrap_or(1.0)).round() as u32,
        )));
        window
            .set_size(PhysicalSize::new(w, h))
            .map_err(|error| error.to_string())
    };
    // 便签窗是用 ShowWindow(SW_SHOWNOACTIVATE) 显示的，tao 内部仍当它是隐藏的；
    // 一改窗口样式（set_resizable 会整份重设样式位），WS_VISIBLE 就被抹掉了。
    // 所以改完再按不抢焦点的方式显示一次。
    if let Ok(hwnd) = window.hwnd() {
        let raw = hwnd.0 as isize;
        hexbench_core::sys::show_window_no_activate(raw);
        // 样式是在 tao 的事件线程上排队的，可能比这一下还晚；稍后再露一次。
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(80));
            hexbench_core::sys::show_window_no_activate(raw);
        });
    }
    result
}

/// 便签窗打开时问一下自己是不是收起的（配置里记着）。
#[tauri::command]
pub(super) fn note_rolled(window: tauri::WebviewWindow, app: AppHandle) -> bool {
    let label = window.label();
    note_pins(&app)
        .into_iter()
        .find(|pin| pin.label == label)
        .map(|pin| pin.rolled)
        .unwrap_or(false)
}

/// 发送一条笔记：收起面板 → 把焦点还给呼出前的窗口 → 逐字输入。
///
/// 这是一次性的「代打」：先确认目标窗口还在、前台确实切回去了，再开始输入。
/// 目标程序以管理员权限运行时 `SendInput` 会被 UIPI 静默丢掉，所以失败要把
/// 面板重新叫回来，并给一句人话，而不是让用户对着空输入框发呆。
#[tauri::command]

pub(super) async fn notes_send(
    id: String,
    send_enter: bool,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let root = {
        let shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // A settings change can race the launcher reload. Never press Enter
        // when the user clicked the plain text button (or just turned it off).
        if shared.config.notes.send_enter != send_enter {
            return Err("自动回车设置刚刚更改，请确认按钮后重试。".into());
        }
        hexbench_core::notes::resolve_root(&shared.config.notes.folder)?
    };
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let note = hexbench_core::notes::read(&root, &id)?;
        let text = hexbench_core::notes::send_text(&note.body);
        if text.is_empty() {
            return Err("这条便签没有可输入的文字".to_string());
        }
        let target = LAUNCHER_RETURN
            .lock()
            .ok()
            .and_then(|slot| *slot)
            .filter(|hwnd| hexbench_core::sys::window_valid(*hwnd));
        let Some(target) = target else {
            return Err("先切到要输入的窗口，再呼出面板".to_string());
        };
        hide_launcher(&handle, "note-send");
        thread::sleep(Duration::from_millis(120));
        on_main_thread(&handle, move || hexbench_core::sys::force_foreground(target))?;
        thread::sleep(Duration::from_millis(80));
        let mut front = hexbench_core::sys::foreground_hwnd();
        if front != Some(target) {
            on_main_thread(&handle, move || hexbench_core::sys::force_foreground(target))?;
            thread::sleep(Duration::from_millis(80));
            front = hexbench_core::sys::foreground_hwnd();
        }
        if front != Some(target) {
            reshow_launcher(&handle);
            return Err("无法切回目标窗口，可能已最小化，或被系统拦住".to_string());
        }
        if !hexbench_core::sys::type_text(&text) {
            reshow_launcher(&handle);
            return Err("无法输入文字，目标程序可能以管理员权限运行。".to_string());
        }
        if send_enter && !hexbench_core::sys::press_enter() {
            reshow_launcher(&handle);
            return Err("文字已输入，但未能按下回车。".to_string());
        }
        log::info!("notes: sent {} char(s) to {target}", text.chars().count());
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// 把便签的文字放进剪贴板：有的环境里「发送」（模拟按键）没反应，
/// 复制出来自己粘一下就能用。
#[tauri::command(async)]
pub(super) fn notes_copy_text(id: String, state: State<'_, AppState>) -> Result<(), String> {
    let root = {
        let shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        hexbench_core::notes::resolve_root(&shared.config.notes.folder)?
    };
    let note = hexbench_core::notes::read(&root, &id)?;
    let text = hexbench_core::notes::send_text(&note.body);
    if text.is_empty() {
        return Err("这条便签没有可复制的文字".to_string());
    }
    hexbench_core::sys::set_clipboard_text(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pin(label: &str, (x, y): (i32, i32)) -> NotePin {
        NotePin {
            id: format!("{label}.md"),
            label: label.to_string(),
            x,
            y,
            w: NOTE_DEFAULT_W,
            h: NOTE_DEFAULT_H,
            rolled: false,
        }
    }

    #[test]
    fn early_close_is_claimed_once_by_its_own_window() {
        let mut shared = Shared::new(Config::default());
        shared.config.notes.pinned = vec![pin("note-1", (0, 0)), pin("note-2", (400, 0))];
        assert!(shared.queue_note_close("note-1"));
        assert!(shared.queue_note_close("note-1"));
        assert!(!shared.take_note_close("note-2"));
        assert!(shared.take_note_close("note-1"));
        assert!(!shared.take_note_close("note-1"));
        assert!(!shared.queue_note_close("note-3"));
        assert!(shared.queue_note_close("note-2"));
        assert!(shared.take_note_close("note-2"));
    }

    #[test]
    fn consecutive_pins_avoid_each_other_and_launcher() {
        let panel = (744, 231, 640, 680);
        let placement = PinPlacement {
            cursor: (850, 480),
            work_area: Some((0, 0, 1920, 1040)),
            panel: Some(panel),
        };
        let mut pins: Vec<NotePin> = Vec::new();
        for n in 1..=4 {
            let p = pin(&format!("note-{n}"), placement.choose(&pins));
            let rect = (p.x, p.y, p.w, p.h);
            assert_eq!(overlap_pixels(rect, panel), 0);
            for other in &pins {
                assert_eq!(overlap_pixels(rect, (other.x, other.y, other.w, other.h)), 0);
            }
            pins.push(p);
        }
    }

    #[test]
    fn tight_negative_work_area_keeps_titles_apart() {
        let placement = PinPlacement {
            cursor: (-410, -450),
            work_area: Some((-460, -500, -20, -40)),
            panel: None,
        };
        let first = placement.choose(&[]);
        let next = placement.choose(&[pin("note-1", first)]);
        assert_ne!(first, next);
        assert!((-460..=-360).contains(&next.0));
        assert!((-500..=-420).contains(&next.1));
    }
}
