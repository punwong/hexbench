use super::*;

const SYNC_FILE: &str = "hexbench-config.json";

pub(super) fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn sync_client(state: &AppState) -> Result<hexbench_core::sync::WebDav, String> {
    let (url, username, sealed) = {
        let shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let settings = &shared.config.sync;
        (
            settings.url.clone(),
            settings.username.clone(),
            settings.password.clone(),
        )
    };
    if url.trim().is_empty() {
        return Err("先填写 WebDAV 地址".to_string());
    }
    let password = hexbench_core::sync::open_secret(&sealed)
        .ok_or_else(|| "无法读取已保存的密码，请重新输入。".to_string())?;
    Ok(hexbench_core::sync::WebDav::new(&url, &username, &password))
}

#[tauri::command(async)]
pub(super) fn sync_test(
    url: String,
    username: String,
    password: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let password = if password.is_empty() {
        let shared = state.shared.lock().unwrap_or_else(|e| e.into_inner());
        let settings = &shared.config.sync;
        if !settings.password.is_empty() && (settings.url != url || settings.username != username) {
            return Err("更换服务器或用户名后请重新输入密码".into());
        }
        hexbench_core::sync::open_secret(&settings.password).ok_or("凭据不可用，请重新输入密码")?
    } else {
        password
    };
    hexbench_core::sync::WebDav::new(&url, &username, &password).test()
}

#[tauri::command]
pub(super) fn sync_save(
    url: String,
    username: String,
    password: String,
    enabled: bool,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.update_settings(|live| {
        let mut next = live.clone();
        let settings = &mut next.sync;
        if !password.is_empty() {
            settings.password = hexbench_core::sync::seal_secret(&password);
            if settings.password.is_empty() {
                return Err("无法安全保存密码".into());
            }
        } else if settings.url != url || settings.username != username {
            if !settings.password.is_empty() && !url.is_empty() {
                return Err("更换服务器或用户名后请重新输入密码".into());
            }
            settings.password.clear();
        }
        settings.url = url;
        settings.username = username;
        settings.enabled = enabled;
        Ok(next)
    })?;
    // 通知设置窗口凭据已更新。
    let _ = app.emit("config-changed", ());
    Ok(())
}

#[tauri::command(async)]
pub(super) fn sync_push(state: State<'_, AppState>) -> Result<String, String> {
    let client = sync_client(state.inner())?;
    let mut config = state
        .shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .config
        .clone();
    // 不把本机密文或旧版快捷语归档写进同步文件。
    config.sync.password.clear();
    config.legacy_phrases = None;
    let body = serde_json::to_string_pretty(&config).map_err(|error| error.to_string())?;
    client.put(SYNC_FILE, &body)?;

    {
        let mut shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        shared.config.sync.last_push = now_secs();
    }
    state.persist_current().map_err(|e| e.to_string())?;
    Ok("已将本机设置上传到云端。".to_string())
}

#[tauri::command(async)]
pub(super) fn sync_pull(app: AppHandle, state: State<'_, AppState>) -> Result<String, String> {
    let client = sync_client(state.inner())?;
    let Some(text) = client.get(SYNC_FILE)? else {
        return Err("云端还没有设置，请先上传本机设置。".to_string());
    };
    let mut remote: Config =
        serde_json::from_str(&text).map_err(|error| format!("无法读取云端设置：{error}"))?;

    let (before, after) = state.update_settings(move |live| {
        remote.sync = live.sync.clone();
        remote.sync.last_pull = now_secs();
        config::merge_desktop_from_sync(&mut remote.desktop, &live.desktop);
        remote.desktop.enabled = live.desktop.enabled;
        remote.desktop.keep_on_show_desktop = live.desktop.keep_on_show_desktop;
        remote.profiles = live.profiles.clone();
        remote.keyboard.icon_x = live.keyboard.icon_x;
        remote.keyboard.icon_y = live.keyboard.icon_y;
        if !live.notes.pinned.is_empty() && live.notes.folder != remote.notes.folder {
            return Err("同步将改变便签目录，请先关闭桌面便签".into());
        }
        remote.notes.pinned = live.notes.pinned.clone();
        remote.legacy_phrases = live.legacy_phrases.clone();
        Ok(remote)
    })?;
    config_store::notify(&app, &before, &after);
    Ok("已应用云端设置。".to_string())
}
