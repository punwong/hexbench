use super::desktop::apply_fence_windows;
use super::launcher_window::now_millis;
use super::*;

// ---------------------------------------------------------------- 显示器方案

/// 把当前布局记成一套显示器方案（不动当前设置）。
fn capture_display_profile(
    app: &AppHandle,
    signature: &str,
    summary: &str,
    name: Option<String>,
) -> hexbench_core::config::DisplayProfile {
    let state = app.state::<AppState>();
    let shared = state
        .shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let number = shared.config.profiles.items.len() + 1;
    let fences = shared
        .config
        .desktop
        .fences
        .iter()
        .map(|fence| hexbench_core::config::FenceLayout {
            id: fence.id.clone(),
            monitor: fence.monitor.clone(),
            x: fence.x,
            y: fence.y,
            w: fence.w,
            h: fence.h,
            pixel_x: fence.pixel_x,
            pixel_y: fence.pixel_y,
            pixel_w: fence.pixel_w,
            pixel_h: fence.pixel_h,
            rolled: fence.rolled,
            visible: fence.visible,
        })
        .collect();
    hexbench_core::config::DisplayProfile {
        id: format!("p{}", now_millis()),
        name: name.unwrap_or_else(|| format!("方案 {number}")),
        signature: signature.to_string(),
        summary: summary.to_string(),
        trigger: shared.config.trigger.clone(),
        fences,
    }
}

/// 套用一套方案：边缘设置 + 每个格子的显示器与矩形。
fn apply_display_profile(app: &AppHandle, id: &str) -> bool {
    let state = app.state::<AppState>();
    let profile = {
        let shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        shared
            .config
            .profiles
            .items
            .iter()
            .find(|profile| profile.id == id)
            .cloned()
    };
    let Some(profile) = profile else {
        return false;
    };
    {
        let mut shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        shared.config.trigger = profile.trigger.clone();
        for layout in &profile.fences {
            if let Some(fence) = shared
                .config
                .desktop
                .fences
                .iter_mut()
                .find(|fence| fence.id == layout.id)
            {
                fence.monitor = layout.monitor.clone();
                fence.x = layout.x;
                fence.y = layout.y;
                fence.w = layout.w;
                fence.h = layout.h;
                fence.pixel_x = layout.pixel_x;
                fence.pixel_y = layout.pixel_y;
                fence.pixel_w = layout.pixel_w;
                fence.pixel_h = layout.pixel_h;
                fence.rolled = layout.rolled;
                fence.visible = layout.visible;
            }
        }
        shared.config.profiles.active = profile.id.clone();
    }
    if let Err(error) = state.persist_current() {
        log::warn!("profile: save failed: {error}");
    }
    apply_fence_windows(app);
    let _ = app.emit("config-changed", ());
    log::info!("profile: applied {} ({})", profile.name, profile.summary);
    true
}

/// 屏幕组合变了：按指纹切到对应方案；没见过的组合就把当前布局记成一套新方案。
pub(super) fn sync_display_profile(app: &AppHandle, monitors: &[hexbench_core::model::Monitor]) {
    let signature = hexbench_core::config::display_signature(monitors);
    let summary = hexbench_core::config::display_summary(monitors);
    let state = app.state::<AppState>();
    let (auto, active, matching) = {
        let shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (
            shared.config.profiles.auto_switch,
            shared.config.profiles.active.clone(),
            shared
                .config
                .profiles
                .items
                .iter()
                .find(|profile| profile.signature == signature)
                .map(|profile| profile.id.clone()),
        )
    };
    if !auto {
        return;
    }
    if let Some(id) = matching {
        if id != active {
            apply_display_profile(app, &id);
        }
        return;
    }
    // 没见过的组合：把现在的布局记下来，作为这套屏幕的方案并设为当前。
    let profile = capture_display_profile(app, &signature, &summary, None);
    {
        let mut shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        shared.config.profiles.items.push(profile.clone());
        shared.config.profiles.active = profile.id.clone();
    }
    if let Err(error) = state.persist_current() {
        log::warn!("profile: save failed: {error}");
    }
    let _ = app.emit("config-changed", ());
    log::info!(
        "profile: new display set {} -> {} ({})",
        summary,
        profile.name,
        signature
    );
}

/// 把当前布局存成一套新方案（设置页的「保存当前布局」）。
#[tauri::command(async)]
pub(super) fn profile_capture(
    name: Option<String>,
    app: AppHandle,
) -> Result<hexbench_core::config::DisplayProfile, String> {
    let monitors = sample_layout(&app.state::<AppState>());
    if monitors.is_empty() {
        return Err("暂时无法读取显示器布局，请稍后重试。".into());
    }
    let signature = hexbench_core::config::display_signature(&monitors);
    let summary = hexbench_core::config::display_summary(&monitors);
    let profile = capture_display_profile(&app, &signature, &summary, name);
    let state = app.state::<AppState>();
    {
        let mut shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        shared.config.profiles.items.push(profile.clone());
        shared.config.profiles.active = profile.id.clone();
    }
    state.persist_current().map_err(|error| error.to_string())?;
    let _ = app.emit("config-changed", ());
    Ok(profile)
}

#[tauri::command(async)]
pub(super) fn profile_apply(id: String, app: AppHandle) -> Result<(), String> {
    if apply_display_profile(&app, &id) {
        Ok(())
    } else {
        Err("这个方案已经不存在了".to_string())
    }
}

#[tauri::command(async)]
pub(super) fn profile_delete(id: String, app: AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    {
        let mut shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        shared.config.profiles.items.retain(|profile| profile.id != id);
        if shared.config.profiles.active == id {
            shared.config.profiles.active.clear();
        }
    }
    state.persist_current().map_err(|error| error.to_string())?;
    let _ = app.emit("config-changed", ());
    Ok(())
}

#[tauri::command(async)]
pub(super) fn profile_rename(id: String, name: String, app: AppHandle) -> Result<(), String> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err("名字不能为空".to_string());
    }
    let state = app.state::<AppState>();
    {
        let mut shared = state
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(profile) = shared
            .config
            .profiles
            .items
            .iter_mut()
            .find(|profile| profile.id == id)
        else {
            return Err("这个方案已经不存在了".to_string());
        };
        profile.name = name;
    }
    state.persist_current().map_err(|error| error.to_string())?;
    let _ = app.emit("config-changed", ());
    Ok(())
}
