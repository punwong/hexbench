use super::desktop::{desktop_snapshot, is_under_path};
use super::directory::launcher_move_into;
use super::*;

// ---------- 整理规则 ----------
//
// 规则盒 = 收纳盒 + 一组「什么文件、从哪儿收、收进哪个子目录」。匹配只看
// 源目录的第一层；先命中的规则决定去向。盒子自己和所有幕后目录永远跳过，
// 否则「收进去的文件」会再次被当成候选。

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(super) struct RuleMatchDto {
    pub(super) path: String,
    pub(super) name: String,
    /// 命中的规则名，预览时告诉用户「按哪条收」。
    pub(super) rule: String,
    /// 收进盒子的哪个子目录（空 = 盒子根）。
    pub(super) subdir: String,
    pub(super) size: u64,
}

#[derive(Serialize, Clone, Copy, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct RuleRunDto {
    pub(super) matched: usize,
    pub(super) moved: usize,
}

/// 隐藏 / 系统文件（`desktop.ini`、卷标这类）不参与整理。
fn is_hidden_entry(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
        meta.file_attributes() & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

fn rule_matches(rule: &FenceRule, path: &Path, meta: &std::fs::Metadata) -> bool {
    let is_dir = meta.is_dir();
    if !rule.exts.is_empty() {
        // 按扩展名挑的时候只认文件：目录没有扩展名，收进去也说不清。
        if is_dir {
            return false;
        }
        let ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("")
            .to_lowercase();
        if !rule.exts.iter().any(|wanted| wanted == &ext) {
            return false;
        }
    }
    let needle = rule.name_contains.trim().to_lowercase();
    if !needle.is_empty() {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("")
            .to_lowercase();
        if !name.contains(&needle) {
            return false;
        }
    }
    let megabytes = meta.len() as f64 / (1024.0 * 1024.0);
    if rule.min_mb > 0 && megabytes < rule.min_mb as f64 {
        return false;
    }
    if rule.max_mb > 0 && megabytes > rule.max_mb as f64 {
        return false;
    }
    if rule.older_than_days > 0 {
        let Ok(modified) = meta.modified() else {
            return false;
        };
        let age = std::time::SystemTime::now()
            .duration_since(modified)
            .unwrap_or_default();
        if age < Duration::from_secs(rule.older_than_days as u64 * 86_400) {
            return false;
        }
    }
    true
}

fn collect_rule_matches(fence: &FenceSettings, stores: &[PathBuf]) -> Vec<RuleMatchDto> {
    let box_path = PathBuf::from(&fence.path);
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut hits = Vec::new();
    for rule in fence.rules.iter().filter(|rule| rule.enabled) {
        for source in &rule.sources {
            let dir = PathBuf::from(source.trim());
            if !dir.is_dir() {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let key = path.to_string_lossy().to_lowercase();
                if seen.contains(&key) {
                    continue;
                }
                // 已经在盒子里的、或者落在任何一个幕后目录里的，都不算候选。
                if is_under_path(&path, &box_path) || stores.iter().any(|store| is_under_path(&path, store)) {
                    continue;
                }
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                if is_hidden_entry(&meta) || !rule_matches(rule, &path, &meta) {
                    continue;
                }
                seen.insert(key);
                hits.push(RuleMatchDto {
                    path: path.to_string_lossy().to_string(),
                    name: path
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_default(),
                    rule: rule.name.clone(),
                    subdir: rule.subdir.clone(),
                    size: meta.len(),
                });
                // 一次别收太多：真出错了（规则写宽了）也来得及停手。
                if hits.len() >= 5000 {
                    return hits;
                }
            }
        }
    }
    hits
}

fn rule_box_stores(app: &AppHandle) -> Vec<PathBuf> {
    desktop_snapshot(app)
        .fences
        .iter()
        .filter(|fence| fence.is_bucket() && !fence.path.trim().is_empty())
        .map(|fence| PathBuf::from(&fence.path))
        .collect()
}

/// 按规则整理一格。移动走 `launcher_move_into`：撞名自动编号、记撤销、
/// 广播刷新，和手动拖进去是同一条路。
fn automatic_rules_enabled(app: &AppHandle, id: &str) -> bool {
    let desktop = desktop_snapshot(app);
    desktop.enabled
        && desktop
            .fences
            .iter()
            .any(|fence| fence.id == id && fence.is_bucket() && fence.rules_auto)
}

pub(super) fn run_rule_box(app: &AppHandle, id: &str, automatic: bool) -> RuleRunDto {
    let Some(fence) = desktop_snapshot(app)
        .fences
        .into_iter()
        .find(|fence| fence.id == id && fence.is_bucket())
    else {
        return RuleRunDto::default();
    };
    let stores = rule_box_stores(app);
    let hits = collect_rule_matches(&fence, &stores);
    if hits.is_empty() {
        return RuleRunDto::default();
    }
    let matched = hits.len();
    let mut groups: std::collections::BTreeMap<String, Vec<String>> = std::collections::BTreeMap::new();
    for hit in hits {
        groups.entry(hit.subdir).or_default().push(hit.path);
    }
    let mut moved = 0;
    for (subdir, paths) in groups {
        if automatic && !automatic_rules_enabled(app, id) {
            break;
        }
        let mut dest = PathBuf::from(&fence.path);
        if !subdir.trim().is_empty() {
            dest.push(subdir.trim());
        }
        if std::fs::create_dir_all(&dest).is_err() {
            continue;
        }
        match launcher_move_into(dest.to_string_lossy().to_string(), paths, app.clone()) {
            Ok(count) => moved += count,
            Err(error) => {
                log::warn!("fence {id}: 停止本轮整理：{error}");
                break;
            }
        }
    }
    if moved > 0 {
        log::info!("fence {id}: rules collected {moved} item(s)");
    }
    RuleRunDto { matched, moved }
}

#[tauri::command(async)]
pub(super) fn fence_rule_preview(id: String, app: AppHandle) -> Vec<RuleMatchDto> {
    let Some(fence) = desktop_snapshot(&app)
        .fences
        .into_iter()
        .find(|fence| fence.id == id && fence.is_bucket())
    else {
        return Vec::new();
    };
    collect_rule_matches(&fence, &rule_box_stores(&app))
}

#[tauri::command(async)]
pub(super) fn fence_rule_run(id: String, app: AppHandle) -> RuleRunDto {
    run_rule_box(&app, &id, false)
}

/// 等源目录安静下来再整理：解压 / 批量复制会连发几百个事件，边收边发容易撞名。
static RULE_DIRTY: Mutex<Vec<(String, Instant)>> = Mutex::new(Vec::new());
const RULE_DEBOUNCE: Duration = Duration::from_millis(1500);

/// watcher 看到某处变化：把「源目录命中这次变化」的规则盒排进队列。
pub(super) fn mark_rules_dirty(app: &AppHandle, changed: &[PathBuf]) {
    let desktop = desktop_snapshot(app);
    if !desktop.enabled {
        return;
    }
    let now = Instant::now();
    let mut dirty = RULE_DIRTY.lock().unwrap();
    for fence in desktop
        .fences
        .iter()
        .filter(|fence| fence.is_bucket() && fence.rules_auto && !fence.rules.is_empty())
    {
        let hit = fence
            .rules
            .iter()
            .filter(|rule| rule.enabled)
            .flat_map(|rule| rule.sources.iter())
            .any(|source| {
                let source = PathBuf::from(source.trim());
                changed.iter().any(|path| is_under_path(path, &source))
            });
        if !hit {
            continue;
        }
        match dirty.iter_mut().find(|(slot, _)| *slot == fence.id) {
            // 还在变化就往后推，等到安静了再整理。
            Some((_, at)) => *at = now,
            None => dirty.push((fence.id.clone(), now)),
        }
    }
}

/// 规则盒的后台整理线程：启动时把现有的规则盒排一次（关掉应用期间新增的
/// 文件也要收），之后只按 watcher 的信号跑。
pub(super) fn spawn_rule_engine(app: AppHandle) {
    thread::spawn(move || {
        {
            let desktop = desktop_snapshot(&app);
            if desktop.enabled {
                let now = Instant::now();
                let mut dirty = RULE_DIRTY.lock().unwrap();
                for fence in desktop
                    .fences
                    .iter()
                    .filter(|fence| fence.is_bucket() && fence.rules_auto && !fence.rules.is_empty())
                {
                    dirty.push((fence.id.clone(), now));
                }
            }
        }
        loop {
            thread::sleep(Duration::from_millis(600));
            let due: Vec<String> = {
                let mut dirty = RULE_DIRTY.lock().unwrap();
                let now = Instant::now();
                let ready = dirty
                    .iter()
                    .filter(|(_, at)| now.duration_since(*at) >= RULE_DEBOUNCE)
                    .map(|(id, _)| id.clone())
                    .collect();
                dirty.retain(|(_, at)| now.duration_since(*at) < RULE_DEBOUNCE);
                ready
            };
            for id in due {
                if automatic_rules_enabled(&app, &id) {
                    let _ = run_rule_box(&app, &id, true);
                }
            }
        }
    });
}
