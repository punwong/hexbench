//! Tray quit must outlive the editor debounce timers, including in hidden windows.
use super::*;
use std::collections::HashSet;
use std::sync::mpsc::{Sender, channel};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};

struct Check {
    id: u32,
    tx: Sender<(String, bool)>,
}

static ACTIVE: Mutex<Option<Check>> = Mutex::new(None);
static NEXT: AtomicU32 = AtomicU32::new(1);

#[tauri::command]
pub(super) fn quit_saved(window: tauri::WebviewWindow, id: u32, saved: bool) {
    let active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(check) = active.as_ref().filter(|c| c.id == id) {
        let _ = check.tx.send((window.label().to_owned(), saved));
    }
}

pub(super) fn request_quit(app: &AppHandle) {
    let (tx, rx) = channel();
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    {
        let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        if active.is_some() || QUITTING.load(Ordering::SeqCst) {
            return;
        }
        *active = Some(Check { id, tx });
    }
    let app = app.clone();
    thread::spawn(move || {
        let mut pending: HashSet<String> = app
            .webview_windows()
            .into_keys()
            .filter(|label| label == "main" || label == "launcher" || label.starts_with(NOTE_LABEL_PREFIX))
            .collect();
        for label in &pending {
            let _ = app.emit_to(label.as_str(), "prepare-quit", id);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while !pending.is_empty() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let Ok((label, saved)) = rx.recv_timeout(remaining) else {
                break;
            };
            if !saved && pending.contains(&label) {
                break;
            }
            pending.remove(&label);
        }
        // A note may have finished unpinning, or a closed settings window may
        // have been recycled during this check.
        pending.retain(|label| app.get_webview_window(label).is_some());
        if pending.is_empty() {
            finish_quit(&app);
            return;
        }
        app.dialog()
            .message(
                "有窗口未能确认保存，可能存在编辑冲突、图片导入或写入超时。继续退出会丢失尚未保存的内容。",
            )
            .title("HexBench")
            .buttons(MessageDialogButtons::OkCancelCustom(
                "仍然退出".into(),
                "返回检查".into(),
            ))
            .show(move |discard| {
                if discard {
                    finish_quit(&app);
                } else {
                    for label in pending {
                        if let Some(window) = app.get_webview_window(&label) {
                            let _ = window.show();
                            let _ = window.set_focus();
                        }
                    }
                    *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = None;
                }
            });
    });
}

/// Quit for real: clear the screen, then exit hard so a slow WebView2
/// teardown cannot look like a frozen app.
fn finish_quit(app: &AppHandle) {
    QUITTING.store(true, Ordering::SeqCst);
    taskbar::remove();
    hide_all_windows(app);
    thread::spawn(|| {
        // Safety net in case the hard exit below never runs.
        thread::spawn(|| {
            thread::sleep(Duration::from_secs(3));
            std::process::exit(0);
        });
        thread::sleep(Duration::from_millis(80));
        log::info!("quit: exiting");
        log::logger().flush();
        std::process::exit(0);
    });
}
