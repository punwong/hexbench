use super::webdav::now_secs;
use super::*;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct UpdateInfoDto {
    version: String,
    notes: String,
    date: String,
}

/// Keep the verified download and its exact installer together. Never re-query
/// "latest" between the download and the user's install click.
pub(super) struct PendingUpdate {
    version: String,
    pub(super) install: Box<dyn FnOnce() -> Result<(), String> + Send>,
}

#[derive(Clone, Serialize)]
struct UpdateProgress {
    downloaded: u64,
    total: Option<u64>,
}

fn build_updater(app: &AppHandle) -> Result<tauri_plugin_updater::Updater, String> {
    let endpoint = {
        let state = app.state::<AppState>();
        let shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        shared.config.updates.endpoint.clone()
    };

    let mut builder = app.updater_builder();
    if !endpoint.trim().is_empty() {
        let url: tauri::Url = endpoint
            .trim()
            .parse()
            .map_err(|error| format!("更新地址无效：{error}"))?;
        builder = builder.endpoints(vec![url]).map_err(|error| error.to_string())?;
    }
    builder.build().map_err(|error| error.to_string())
}

#[tauri::command]
pub(super) async fn update_check(app: AppHandle) -> Result<Option<UpdateInfoDto>, String> {
    let result = check_once(&app).await;

    let state = app.state::<AppState>();
    let snapshot = {
        let mut status = state.update_status.lock().unwrap();
        status.checked_at = now_secs();
        match &result {
            Ok(info) => {
                status.version = info.as_ref().map(|info| info.version.clone());
                status.notes = info.as_ref().map(|info| info.notes.clone());
                status.date = info.as_ref().map(|info| info.date.clone());
                status.error = None;
            }
            Err(error) => {
                status.version = None;
                status.notes = None;
                status.date = None;
                status.error = Some(error.clone());
            }
        }
        status.clone()
    };
    if let Some(version) = &snapshot.version {
        log::info!("update: {version} available");
    }
    let _ = app.emit("update-status", snapshot);

    result
}

async fn check_once(app: &AppHandle) -> Result<Option<UpdateInfoDto>, String> {
    let updater = build_updater(app)?;
    let update = updater.check().await.map_err(|error| error.to_string())?;
    Ok(update.map(|update| UpdateInfoDto {
        version: update.version.clone(),
        notes: update.body.clone().unwrap_or_default(),
        date: update
            .date
            .as_ref()
            .map(|date| date.to_string())
            .unwrap_or_default(),
    }))
}

#[tauri::command]
pub(super) fn update_status(state: State<'_, AppState>) -> UpdateStatus {
    state.update_status.lock().unwrap().clone()
}

#[tauri::command]
pub(super) async fn update_download(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<UpdateInfoDto, String> {
    let updater = build_updater(&app)?;
    let Some(update) = updater.check().await.map_err(|error| error.to_string())? else {
        return Err("没有可用的更新".to_string());
    };

    let progress_app = app.clone();
    // 下载回调是按 chunk 来的：直接广播会把所有窗口刷屏，100ms 一条就够了。
    let last_progress = AtomicU64::new(0);
    let received = AtomicU64::new(0);
    let bytes = update
        .download(
            move |chunk, total| {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|elapsed| elapsed.as_millis() as u64)
                    .unwrap_or(0);
                let previous = last_progress.load(Ordering::Relaxed);
                let downloaded = received.fetch_add(chunk as u64, Ordering::Relaxed) + chunk as u64;
                let finished = total.is_some_and(|total| downloaded >= total);
                if now.saturating_sub(previous) < 100 && !finished {
                    return;
                }
                last_progress.store(now, Ordering::Relaxed);
                let _ = progress_app.emit_to("main", "update-progress", UpdateProgress { downloaded, total });
            },
            || {},
        )
        .await
        .map_err(|error| error.to_string())?;

    let info = UpdateInfoDto {
        version: update.version.clone(),
        notes: update.body.clone().unwrap_or_default(),
        date: update
            .date
            .as_ref()
            .map(|date| date.to_string())
            .unwrap_or_default(),
    };
    let pending = PendingUpdate {
        version: info.version.clone(),
        install: Box::new(move || update.install(bytes).map_err(|error| error.to_string())),
    };
    *state.pending_update.lock().unwrap_or_else(|e| e.into_inner()) = Some(pending);
    Ok(info)
}

#[tauri::command(async)]
pub(super) fn update_install(version: String, state: State<'_, AppState>) -> Result<(), String> {
    let pending = {
        let mut slot = state.pending_update.lock().unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_none_or(|p| p.version != version) {
            return Err("待安装版本已变化，请重新检查更新".into());
        }
        slot.take().ok_or("还没有下载更新包")?
    };
    (pending.install)()
}
