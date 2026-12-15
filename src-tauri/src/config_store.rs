//! Single disk writer. Take a fresh snapshot *after* acquiring the write gate.
//! Callers must release Shared before entering this module. No I/O under Shared.
use super::desktop::wake_fence_manager;
use super::keyboard::restore_keyboard_icon;
use super::*;

static WRITER: Mutex<()> = Mutex::new(());

impl AppState {
    pub(super) fn persist_current(&self) -> std::io::Result<()> {
        let _writer = WRITER.lock().unwrap_or_else(|e| e.into_inner());
        let current = self
            .shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .config
            .clone();
        config::save(&self.config_path, &current)
    }

    pub(super) fn update_settings(
        &self,
        edit: impl FnOnce(&Config) -> Result<Config, String>,
    ) -> Result<(Config, Config), String> {
        let _writer = WRITER.lock().unwrap_or_else(|e| e.into_inner());
        let (before, after) = {
            let mut shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            let after = edit(&shared.config)?;
            let before = std::mem::replace(&mut shared.config, after.clone());
            (before, after)
        };
        if let Err(error) = config::save(&self.config_path, &after) {
            let mut shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            if shared.config == after {
                shared.config = before;
            }
            return Err(error.to_string());
        }
        Ok((before, after))
    }
}

pub(super) fn notify(app: &AppHandle, before: &Config, after: &Config) {
    if before.ui.theme != after.ui.theme {
        push_theme_to_windows(app);
    }
    if before.launcher.gestures != after.launcher.gestures {
        push_gestures_to_windows(app, &after.launcher.gestures);
    }
    if before.hotkeys != after.hotkeys
        || before.keyboard.hotkey != after.keyboard.hotkey
        || before.keyboard.enabled != after.keyboard.enabled
        || before.launcher.enabled != after.launcher.enabled
    {
        register_hotkeys(app);
    }
    if before.keyboard.enabled != after.keyboard.enabled
        || before.keyboard.floating_icon != after.keyboard.floating_icon
        || before.ui.theme != after.ui.theme
    {
        restore_keyboard_icon(app);
    }
    if before.desktop != after.desktop {
        wake_fence_manager();
    }
    if before.launcher.web_enabled != after.launcher.web_enabled
        || before.launcher.sites != after.launcher.sites
    {
        if !after.launcher.web_enabled || after.launcher.sites.is_empty() {
            let _ = web_panel::sync_web_side(app, false);
            web_panel::close_site_window(app);
        } else if let Some(web) = web_window_handle() {
            let _ = web.eval("window.refreshSites?.()");
        } else if let Err(error) = ensure_web_window(app) {
            log::warn!("web: pre-build after enabling failed: {error}");
        }
    }
    if before.launcher != after.launcher || before.notes != after.notes {
        let _ = app.emit("launcher-changed", ());
    }
    let _ = app.emit("config-changed", ());
}
