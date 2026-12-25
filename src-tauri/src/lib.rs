use cache_engine::{
    benchmark_read, effective_available, index_folder, is_dangerous_folder, is_protected_path,
    pressure_cooldown_elapsed, profile_preset, protected_pids, prune_usage, safe_budget,
    scan_folder_detailed, select_with_skipped, smart_score, suggested_cache_bytes, warm_files,
    CacheConfig, Generation, RuleSet, UsageRecord, UsageTracker,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use sysinfo::System;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{Manager, State, WindowEvent};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub folders: Vec<String>,
    pub cache_gb: f64,
    pub max_file_mb: u64,
    pub refresh_min: u64,
    pub auto_cache: bool,
    pub profile: String,
    /// Folders switched off (kept in the list, not cached).
    pub disabled_folders: Vec<String>,
    /// Glass effect intensity, 0-100.
    pub glass_intensity: u32,
    /// "smart" or "manual".
    pub mode: String,
    /// Whole drives added for Smart Drive, e.g. "H:\\".
    pub drives: Vec<String>,
    pub disabled_drives: Vec<String>,
    pub always_keep: Vec<String>,
    pub never_cache: Vec<String>,
    /// Learn file usage with ETW (needs administrator).
    pub learning: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            folders: Vec::new(),
            cache_gb: 2.0,
            max_file_mb: 512,
            refresh_min: 10,
            auto_cache: true,
            profile: "balanced".into(),
            disabled_folders: Vec::new(),
            glass_intensity: 50,
            mode: "smart".into(),
            drives: Vec::new(),
            disabled_drives: Vec::new(),
            always_keep: Vec::new(),
            never_cache: Vec::new(),
            learning: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Status {
    pub running: bool,
    pub busy: bool,
    pub cached_files: usize,
    pub cached_bytes: u64,
    pub total_ram: u64,
    pub free_ram: u64,
    pub used_ram: u64,
    pub last_mb_per_sec: f64,
    pub cached_ram: u64,
    pub refresh_count: u64,
    pub top_files: Vec<String>,
    pub skipped_files: Vec<String>,
    pub pinned_files: usize,
    pub pinned_bytes: u64,
    pub locked_bytes: u64,
    pub pin_mode: String,
    pub progress_done: usize,
    pub progress_total: usize,
    pub last_speed_test: String,
    pub log: Vec<String>,
    pub paused: bool,
    pub mode: String,
    pub smart_line: String,
    pub learning_status: String,
    pub is_admin: bool,
    pub index_files: usize,
    pub most_used: Vec<MostUsed>,
    pub suggested_gb: f64,
    pub learned_files: usize,
    pub total_opens: u64,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct MostUsed {
    pub path: String,
    pub size: u64,
    pub opens: u32,
    pub last_opened: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct UsageEntrySer {
    opens: u32,
    last_seen: u64,
}

struct Inner {
    settings: Settings,
    status: Status,
    cached_paths: Vec<PathBuf>,
    pinned: Vec<PinnedFile>,
    reasons: std::collections::HashMap<PathBuf, String>,
    usage: std::collections::HashMap<String, UsageEntrySer>,
    app_handle: Option<tauri::AppHandle>,
}

/// A file kept resident in RAM through a read-only memory-mapped view.
/// When `locked` is true its pages are also VirtualLock-ed. Dropping
/// unmaps the view and closes the mapping, releasing the memory and
/// allowing the file to be updated/deleted again.
struct PinnedFile {
    path: PathBuf,
    size: u64,
    locked: bool,
    #[cfg(windows)]
    view: usize,
    #[cfg(windows)]
    mapping: isize,
}

// The raw addresses are only used on drop (unmap/close), never shared
// for concurrent reads, so moving PinnedFile between threads is safe.
unsafe impl Send for PinnedFile {}

impl Drop for PinnedFile {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            use windows::Win32::Foundation::{CloseHandle, HANDLE};
            use windows::Win32::System::Memory::{
                UnmapViewOfFile, VirtualUnlock, MEMORY_MAPPED_VIEW_ADDRESS,
            };
            if self.view != 0 {
                if self.locked {
                    let _ = VirtualUnlock(self.view as *const std::ffi::c_void, self.size as usize);
                }
                let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.view as *mut std::ffi::c_void,
                });
            }
            if self.mapping != 0 {
                let _ = CloseHandle(HANDLE(self.mapping as *mut std::ffi::c_void));
            }
        }
        let _ = &self.path;
    }
}

#[derive(Clone)]
struct AppState {
    inner: Arc<Mutex<Inner>>,
    cancel: Arc<AtomicBool>,
    config_path: Arc<Mutex<Option<PathBuf>>>,
    worker_running: Arc<AtomicBool>,
    watcher: Arc<Mutex<Option<notify::RecommendedWatcher>>>,
    generation: Arc<Generation>,
    last_pressure_release: Arc<Mutex<Option<std::time::Instant>>>,
    wake_tx: Arc<Mutex<Option<std::sync::mpsc::Sender<()>>>>,
    disk_prev: Arc<Mutex<Option<(u64, u64, std::time::Instant)>>>,
    pdh: Arc<Mutex<Option<PdhDisk>>>,
    usage_path: Arc<Mutex<Option<PathBuf>>>,
}

fn wake_worker(state: &AppState) {
    if let Some(tx) = state.wake_tx.lock().unwrap().as_ref() {
        let _ = tx.send(());
    }
}

fn enabled_folders(settings: &Settings) -> Vec<String> {
    settings
        .folders
        .iter()
        .filter(|f| {
            !settings
                .disabled_folders
                .iter()
                .any(|d| d.eq_ignore_ascii_case(f))
        })
        .cloned()
        .collect()
}

fn log(inner: &mut Inner, message: impl Into<String>) {
    let line = message.into();
    inner.status.log.push(line);
    if inner.status.log.len() > 200 {
        let excess = inner.status.log.len() - 200;
        inner.status.log.drain(0..excess);
    }
}

fn save_settings_file(state: &AppState, settings: &Settings) {
    if let Some(path) = state.config_path.lock().unwrap().clone() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(settings) {
            let _ = std::fs::write(path, json);
        }
    }
}

fn ram_info() -> (u64, u64, u64) {
    let mut system = System::new();
    system.refresh_memory();
    (
        system.total_memory(),
        system.available_memory(),
        system.used_memory(),
    )
}

/// Windows system cache (standby list + system working set) in bytes.
/// sysinfo reports free == available on Windows, so the old
/// available-minus-free formula was always 0. GetPerformanceInfo is the
/// documented source: SystemCache (pages) * PageSize.
fn cached_ram_info() -> u64 {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
        let mut info = PERFORMANCE_INFORMATION {
            cb: std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32,
            ..Default::default()
        };
        if GetPerformanceInfo(&mut info, info.cb).is_ok() {
            return (info.SystemCache as u64).saturating_mul(info.PageSize as u64);
        }
        0
    }
    #[cfg(not(windows))]
    {
        0
    }
}

#[tauri::command]
fn get_status(state: State<AppState>) -> Status {
    let (total, free, used) = ram_info();
    let mut inner = state.inner.lock().unwrap();
    inner.status.total_ram = total;
    inner.status.free_ram = free;
    inner.status.used_ram = used;
    inner.status.cached_ram = cached_ram_info();
    inner.status.suggested_gb = suggested_cache_bytes(total) as f64 / 1073741824.0;
    inner.status.mode = inner.settings.mode.clone();
    inner.status.learned_files = inner.usage.len();
    inner.status.total_opens = inner.usage.values().map(|u| u.opens as u64).sum();
    inner.status.is_admin = is_admin();
    if inner.status.learning_status.is_empty() {
        inner.status.learning_status = learning_status_text(&inner.settings);
    }
    inner.status.clone()
}

#[tauri::command]
fn get_settings(state: State<AppState>) -> Settings {
    state.inner.lock().unwrap().settings.clone()
}

#[tauri::command]
fn save_settings(state: State<AppState>, settings: Settings) {
    {
        let mut inner = state.inner.lock().unwrap();
        inner.settings = settings.clone();
        inner.status.mode = settings.mode.clone();
        inner.status.learning_status = learning_status_text(&settings);
        log(&mut inner, "Settings saved.");
    }
    save_settings_file(&state, &settings);
}

#[tauri::command]
fn add_folder(state: State<AppState>, path: String) -> Settings {
    let settings = {
        let mut inner = state.inner.lock().unwrap();
        if !inner
            .settings
            .folders
            .iter()
            .any(|f| f.eq_ignore_ascii_case(&path))
        {
            inner.settings.folders.push(path.clone());
            if is_dangerous_folder(Path::new(&path)) {
                log(
                    &mut inner,
                    format!("Warning: {path} looks like a whole drive or system folder. Caching it may be slow; a specific game/software folder works better."),
                );
            } else {
                log(&mut inner, format!("Folder added: {path}"));
            }
        }
        inner.settings.clone()
    };
    save_settings_file(&state, &settings);
    // A folder added while running loads and is watched at once.
    if state.inner.lock().unwrap().status.running {
        setup_watcher(&state);
        wake_worker(&state);
    }
    settings
}

#[tauri::command]
fn set_folder_enabled(state: State<AppState>, path: String, enabled: bool) -> Settings {
    let settings = {
        let mut inner = state.inner.lock().unwrap();
        inner
            .settings
            .disabled_folders
            .retain(|f| !f.eq_ignore_ascii_case(&path));
        if !enabled {
            inner.settings.disabled_folders.push(path.clone());
            // Off frees its RAM at once.
            let root = PathBuf::from(&path);
            inner.pinned.retain(|p| !p.path.starts_with(&root));
            inner.cached_paths.retain(|p| !p.starts_with(&root));
            inner.status.pinned_files = inner.pinned.len();
            inner.status.pinned_bytes = inner.pinned.iter().map(|p| p.size).sum();
            inner.status.locked_bytes = inner
                .pinned
                .iter()
                .filter(|p| p.locked)
                .map(|p| p.size)
                .sum();
        }
        log(
            &mut inner,
            format!("Folder {}: {path}", if enabled { "on" } else { "off" }),
        );
        inner.settings.clone()
    };
    save_settings_file(&state, &settings);
    if enabled && state.inner.lock().unwrap().status.running {
        setup_watcher(&state);
        wake_worker(&state);
    }
    settings
}

#[tauri::command]
fn remove_folder(state: State<AppState>, path: String) -> Settings {
    // No generation bump: removing one folder cancels only that folder.
    // The loading loop skips files whose folder is no longer enabled.
    let settings = {
        let mut inner = state.inner.lock().unwrap();
        inner
            .settings
            .folders
            .retain(|f| !f.eq_ignore_ascii_case(&path));
        inner
            .settings
            .disabled_folders
            .retain(|f| !f.eq_ignore_ascii_case(&path));
        // Free this folder's RAM at once.
        let root = PathBuf::from(&path);
        inner.pinned.retain(|p| !p.path.starts_with(&root));
        inner.cached_paths.retain(|p| !p.starts_with(&root));
        inner.status.pinned_files = inner.pinned.len();
        inner.status.pinned_bytes = inner.pinned.iter().map(|p| p.size).sum();
        inner.status.locked_bytes = inner
            .pinned
            .iter()
            .filter(|p| p.locked)
            .map(|p| p.size)
            .sum();
        log(&mut inner, format!("Folder removed: {path}"));
        inner.settings.clone()
    };
    save_settings_file(&state, &settings);
    settings
}

/// Try to raise this process's working-set limits so VirtualLock can pin
/// more pages. Microsoft documents that locking is limited to roughly the
/// minimum working set minus overhead. Raising the minimum working set
/// needs the "Increase a process working set" privilege
/// (SeIncreaseWorkingSetPrivilege), which standard users may not hold;
/// without it this call fails, we log the error, and pinning falls back
/// to whatever can be locked plus standby warming.
#[cfg(windows)]
fn raise_working_set_limit(budget: u64) {
    use windows::Win32::System::Memory::{
        SetProcessWorkingSetSizeEx, QUOTA_LIMITS_HARDWS_MIN_DISABLE,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;
    let min = budget.saturating_add(64 * 1024 * 1024) as usize;
    let max = budget.saturating_add(256 * 1024 * 1024) as usize;
    unsafe {
        if let Err(e) = SetProcessWorkingSetSizeEx(
            GetCurrentProcess(),
            min,
            max,
            QUOTA_LIMITS_HARDWS_MIN_DISABLE,
        ) {
            eprintln!("SetProcessWorkingSetSizeEx failed ({e}); VirtualLock will be limited.");
        }
    }
}

/// Map a file read-only, fault its pages in, and try to VirtualLock them.
/// Returns None when mapping is impossible (caller falls back to warming).
#[cfg(windows)]
fn pin_file(path: &Path, size: u64) -> Option<PinnedFile> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, GENERIC_READ};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        OPEN_EXISTING,
    };
    use windows::Win32::System::Memory::{
        CreateFileMappingW, MapViewOfFile, VirtualLock, FILE_MAP_READ, PAGE_READONLY,
    };
    if size == 0 {
        return None;
    }
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let file = CreateFileW(
            PCWSTR(wide.as_ptr()),
            GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        .ok()?;
        let mapping = CreateFileMappingW(file, None, PAGE_READONLY, 0, 0, PCWSTR::null());
        let _ = CloseHandle(file);
        let mapping = mapping.ok()?;
        let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, size as usize);
        if view.Value.is_null() {
            let _ = CloseHandle(mapping);
            return None;
        }
        // Fault every page in so the data is actually resident.
        let base = view.Value as *const u8;
        let mut offset = 0usize;
        let mut sink: u64 = 0;
        while offset < size as usize {
            sink = sink.wrapping_add(*base.add(offset) as u64);
            offset += 4096;
        }
        std::hint::black_box(sink);
        let locked = VirtualLock(view.Value, size as usize).is_ok();
        Some(PinnedFile {
            path: path.to_path_buf(),
            size,
            locked,
            view: view.Value as usize,
            mapping: mapping.0 as isize,
        })
    }
}

#[cfg(not(windows))]
fn pin_file(_path: &Path, _size: u64) -> Option<PinnedFile> {
    None
}

/// Lower this thread's priority so loading does not fight the user.
/// THREAD_MODE_BACKGROUND_BEGIN is deliberately NOT used: it also
/// lowers memory priority, which can make Windows drop warmed pages
/// early. Below-normal priority keeps normal memory priority.
fn set_background_io() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        };
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

// ---------- v0.7 Smart Drive helpers ----------

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn enabled_drives(settings: &Settings) -> Vec<String> {
    settings
        .drives
        .iter()
        .filter(|d| {
            !settings
                .disabled_drives
                .iter()
                .any(|x| x.eq_ignore_ascii_case(d))
        })
        .cloned()
        .collect()
}

/// All cache sources: (path, is_drive).
fn enabled_sources(settings: &Settings) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = enabled_drives(settings)
        .into_iter()
        .map(|d| (d, true))
        .collect();
    out.extend(enabled_folders(settings).into_iter().map(|f| (f, false)));
    out
}

fn rules_of(settings: &Settings) -> RuleSet {
    RuleSet {
        always_keep: settings.always_keep.clone(),
        never_cache: settings.never_cache.clone(),
    }
}

/// "HDD", "SSD", or "Unknown" for a drive/folder path, from sysinfo.
fn drive_kind(path: &str) -> String {
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let want = path.to_lowercase();
    let mut best: Option<(usize, String)> = None;
    for disk in disks.iter() {
        let mount = disk.mount_point().to_string_lossy().to_lowercase();
        if want.starts_with(&mount) {
            let kind = match disk.kind() {
                sysinfo::DiskKind::HDD => "HDD",
                sysinfo::DiskKind::SSD => "SSD",
                _ => "Unknown",
            }
            .to_string();
            if best
                .as_ref()
                .map(|(len, _)| mount.len() > *len)
                .unwrap_or(true)
            {
                best = Some((mount.len(), kind));
            }
        }
    }
    best.map(|(_, k)| k).unwrap_or_else(|| "Unknown".into())
}

fn is_admin() -> bool {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::Security::{
            GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
        };
        use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut returned = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut std::ffi::c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn learning_status_text(settings: &Settings) -> String {
    if !settings.learning {
        "Learning off (turned off in Settings)".into()
    } else if is_admin() {
        "Learning on (administrator)".into()
    } else {
        "Learning off (needs admin) — restart as administrator to learn which files you open".into()
    }
}

fn save_usage_file(state: &AppState) {
    let path = state.usage_path.lock().unwrap().clone();
    if let Some(path) = path {
        let usage = state.inner.lock().unwrap().usage.clone();
        if let Ok(json) = serde_json::to_string(&usage) {
            let _ = std::fs::write(path, json);
        }
    }
}

fn record_usage(state: &AppState, path: &str) {
    let key = path.to_lowercase();
    {
        let mut inner = state.inner.lock().unwrap();
        let entry = inner.usage.entry(key).or_default();
        entry.opens = entry.opens.saturating_add(1);
        entry.last_seen = now_unix();
    }
    save_usage_file(state);
}

#[tauri::command]
fn add_drive(state: State<AppState>, path: String) -> Settings {
    let settings = {
        let mut inner = state.inner.lock().unwrap();
        if !inner
            .settings
            .drives
            .iter()
            .any(|d| d.eq_ignore_ascii_case(&path))
        {
            inner.settings.drives.push(path.clone());
            log(
                &mut inner,
                format!(
                    "Drive added: {path} ({}). Only files you use will be kept in RAM; the whole drive does not fit.",
                    drive_kind(&path)
                ),
            );
        }
        inner.settings.clone()
    };
    save_settings_file(&state, &settings);
    if state.inner.lock().unwrap().status.running {
        setup_watcher(&state);
        wake_worker(&state);
    }
    settings
}

#[tauri::command]
fn set_drive_enabled(state: State<AppState>, path: String, enabled: bool) -> Settings {
    let settings = {
        let mut inner = state.inner.lock().unwrap();
        inner
            .settings
            .disabled_drives
            .retain(|d| !d.eq_ignore_ascii_case(&path));
        if !enabled {
            inner.settings.disabled_drives.push(path.clone());
            let root = PathBuf::from(&path);
            inner.pinned.retain(|p| !p.path.starts_with(&root));
            inner.cached_paths.retain(|p| !p.starts_with(&root));
            refresh_pin_totals(&mut inner);
        }
        log(
            &mut inner,
            format!("Drive {}: {path}", if enabled { "on" } else { "off" }),
        );
        inner.settings.clone()
    };
    save_settings_file(&state, &settings);
    if enabled && state.inner.lock().unwrap().status.running {
        setup_watcher(&state);
        wake_worker(&state);
    }
    settings
}

#[tauri::command]
fn remove_drive(state: State<AppState>, path: String) -> Settings {
    let settings = {
        let mut inner = state.inner.lock().unwrap();
        inner
            .settings
            .drives
            .retain(|d| !d.eq_ignore_ascii_case(&path));
        inner
            .settings
            .disabled_drives
            .retain(|d| !d.eq_ignore_ascii_case(&path));
        let root = PathBuf::from(&path);
        inner.pinned.retain(|p| !p.path.starts_with(&root));
        inner.cached_paths.retain(|p| !p.starts_with(&root));
        refresh_pin_totals(&mut inner);
        log(&mut inner, format!("Drive removed: {path}"));
        inner.settings.clone()
    };
    save_settings_file(&state, &settings);
    settings
}

fn refresh_pin_totals(inner: &mut Inner) {
    inner.status.pinned_files = inner.pinned.len();
    inner.status.pinned_bytes = inner.pinned.iter().map(|p| p.size).sum();
    inner.status.locked_bytes = inner
        .pinned
        .iter()
        .filter(|p| p.locked)
        .map(|p| p.size)
        .sum();
}

#[tauri::command]
fn set_mode(state: State<AppState>, mode: String) -> Settings {
    let settings = {
        let mut inner = state.inner.lock().unwrap();
        inner.settings.mode = if mode == "manual" {
            "manual".into()
        } else {
            "smart".into()
        };
        inner.status.mode = inner.settings.mode.clone();
        let mode_name = inner.settings.mode.clone();
        log(&mut inner, format!("Mode: {mode_name}"));
        inner.settings.clone()
    };
    save_settings_file(&state, &settings);
    let should_auto = settings.mode != "manual" && settings.auto_cache
        && (!settings.drives.is_empty() || !settings.folders.is_empty());
    if should_auto {
        let running = state.inner.lock().unwrap().status.running;
        if !running {
            start_cache_inner(&state, true);
        }
    }
    settings
}

#[tauri::command]
fn pause_cache(state: State<AppState>) {
    state.generation.bump();
    state.cancel.store(true, Ordering::Relaxed);
    let mut inner = state.inner.lock().unwrap();
    inner.status.paused = true;
    inner.status.running = false;
    inner.pinned.clear();
    inner.cached_paths.clear();
    refresh_pin_totals(&mut inner);
    inner.status.cached_files = 0;
    inner.status.cached_bytes = 0;
    inner.status.smart_line = "Paused — RAM and file handles released.".into();
    log(&mut inner, "Paused. RAM and file handles released at once.");
}

#[tauri::command]
fn resume_cache(state: State<AppState>) {
    {
        let mut inner = state.inner.lock().unwrap();
        inner.status.paused = false;
    }
    start_cache_inner(&state, false);
}

#[tauri::command]
fn add_rule(state: State<AppState>, list: String, entry: String) -> Settings {
    let entry = entry.trim().to_string();
    let settings = {
        let mut inner = state.inner.lock().unwrap();
        if !entry.is_empty() {
            let target = if list == "never" {
                &mut inner.settings.never_cache
            } else {
                &mut inner.settings.always_keep
            };
            if !target.iter().any(|e| e.eq_ignore_ascii_case(&entry)) {
                target.push(entry.clone());
            }
            log(
                &mut inner,
                format!(
                    "{}: {entry}",
                    if list == "never" {
                        "Never cache"
                    } else {
                        "Always keep"
                    }
                ),
            );
        }
        inner.settings.clone()
    };
    save_settings_file(&state, &settings);
    if state.inner.lock().unwrap().status.running {
        wake_worker(&state);
    }
    settings
}

#[tauri::command]
fn remove_rule(state: State<AppState>, list: String, entry: String) -> Settings {
    let settings = {
        let mut inner = state.inner.lock().unwrap();
        if list == "never" {
            inner
                .settings
                .never_cache
                .retain(|e| !e.eq_ignore_ascii_case(&entry));
        } else {
            inner
                .settings
                .always_keep
                .retain(|e| !e.eq_ignore_ascii_case(&entry));
        }
        inner.settings.clone()
    };
    save_settings_file(&state, &settings);
    if state.inner.lock().unwrap().status.running {
        wake_worker(&state);
    }
    settings
}

/// Restart elevated so ETW learning can run. Explicit user action only.
#[tauri::command]
fn restart_as_admin(state: State<AppState>) -> Result<(), String> {
    #[cfg(windows)]
    unsafe {
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let wide =
            |text: &str| -> Vec<u16> { text.encode_utf16().chain(std::iter::once(0)).collect() };
        let operation = wide("runas");
        let file: Vec<u16> = exe
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let result = ShellExecuteW(
            None,
            PCWSTR(operation.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        if result.0 as isize > 32 {
            // New elevated copy is starting; close this one.
            let handle = state.inner.lock().unwrap().app_handle.clone();
            if let Some(app) = handle {
                app.exit(0);
            }
            Ok(())
        } else {
            Err("Windows did not start the administrator copy (cancelled?).".into())
        }
    }
    #[cfg(not(windows))]
    {
        let _ = state;
        Err("Administrator restart is Windows-only.".into())
    }
}

// ---------- ETW learning (Microsoft-Windows-Kernel-File) ----------

static ETW_TX: Mutex<Option<std::sync::mpsc::Sender<String>>> = Mutex::new(None);
static ETW_DEVICE_MAP: Mutex<Option<Vec<(String, String)>>> = Mutex::new(None);

fn device_map() -> Vec<(String, String)> {
    let mut guard = ETW_DEVICE_MAP.lock().unwrap();
    if let Some(map) = guard.as_ref() {
        return map.clone();
    }
    let mut map = Vec::new();
    #[cfg(windows)]
    unsafe {
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::QueryDosDeviceW;
        for letter in b'A'..=b'Z' {
            let drive = format!("{}:", letter as char);
            let wide: Vec<u16> = drive.encode_utf16().chain(std::iter::once(0)).collect();
            let mut buffer = vec![0u16; 512];
            let len = QueryDosDeviceW(PCWSTR(wide.as_ptr()), Some(&mut buffer));
            if len > 0 {
                let end = buffer.iter().position(|c| *c == 0).unwrap_or(len as usize);
                let device = String::from_utf16_lossy(&buffer[..end]);
                map.push((device.to_lowercase(), format!("{}:\\", letter as char)));
            }
        }
    }
    *guard = Some(map.clone());
    map
}

/// Turn an ETW device path into a drive-letter path when possible.
fn normalize_etw_path(raw: &str) -> Option<String> {
    let lower = raw.to_lowercase();
    if raw.len() > 3 && raw.as_bytes()[1] == b':' {
        return Some(raw.to_string());
    }
    for (device, drive) in device_map() {
        if lower.starts_with(&device) {
            let rest = &raw[device.len()..];
            return Some(format!("{drive}{}", rest.trim_start_matches('\\')));
        }
    }
    None
}

/// Best-effort extraction of a UTF-16 path from an ETW payload. The
/// Kernel-File Create payload layout is not a stable public contract,
/// so we scan for a plausible path and validate it later against the
/// added drives/folders before recording anything.
fn extract_path_from_payload(data: &[u8]) -> Option<String> {
    if data.len() < 8 {
        return None;
    }
    let units: Vec<u16> = data
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let text: Vec<char> = units
        .iter()
        .map(|u| char::from_u32(*u as u32).unwrap_or('\0'))
        .collect();
    // Find "\Device\" or "X:\" start.
    let mut start: Option<usize> = None;
    for i in 0..text.len().saturating_sub(2) {
        if text[i] == '\\'
            && text[i + 1..]
                .iter()
                .take(7)
                .collect::<String>()
                .eq_ignore_ascii_case("Device\\")
        {
            start = Some(i);
            break;
        }
        if text[i].is_ascii_alphabetic() && text[i + 1] == ':' && text[i + 2] == '\\' {
            start = Some(i);
            break;
        }
    }
    let start = start?;
    let mut path = String::new();
    for ch in &text[start..] {
        if *ch == '\0' || (*ch as u32) < 32 {
            break;
        }
        path.push(*ch);
        if path.len() > 1024 {
            break;
        }
    }
    if path.contains('\\') && path.len() > 4 {
        Some(path)
    } else {
        None
    }
}

#[cfg(windows)]
unsafe extern "system" fn etw_callback(
    record: *mut windows::Win32::System::Diagnostics::Etw::EVENT_RECORD,
) {
    if record.is_null() {
        return;
    }
    let record = &*record;
    // Ignore our own reads, and only learn from Create (12) events,
    // which carry the file name.
    if record.EventHeader.ProcessId == std::process::id() {
        return;
    }
    if record.EventHeader.EventDescriptor.Id != 12 {
        return;
    }
    if record.UserData.is_null() || record.UserDataLength == 0 {
        return;
    }
    let data =
        std::slice::from_raw_parts(record.UserData as *const u8, record.UserDataLength as usize);
    if let Some(raw) = extract_path_from_payload(data) {
        if let Some(path) = normalize_etw_path(&raw) {
            if let Ok(guard) = ETW_TX.lock() {
                if let Some(tx) = guard.as_ref() {
                    let _ = tx.send(path);
                }
            }
        }
    }
}

/// Start ETW learning when elevated. Returns a plain-English status.
/// Never fails silently: the status line says exactly what happened.
fn start_etw_learning(state: &AppState) -> String {
    let settings = state.inner.lock().unwrap().settings.clone();
    if !settings.learning {
        return learning_status_text(&settings);
    }
    if !is_admin() {
        return learning_status_text(&settings);
    }
    #[cfg(windows)]
    {
        use windows::core::{GUID, PCWSTR, PWSTR};
        use windows::Win32::System::Diagnostics::Etw::{
            CloseTrace, ControlTraceW, EnableTraceEx2, OpenTraceW, ProcessTrace, StartTraceW,
            CONTROLTRACE_HANDLE, EVENT_CONTROL_CODE_ENABLE_PROVIDER, EVENT_TRACE_CONTROL_STOP,
            EVENT_TRACE_LOGFILEW, EVENT_TRACE_PROPERTIES, EVENT_TRACE_REAL_TIME_MODE,
            PROCESS_TRACE_MODE_EVENT_RECORD, PROCESS_TRACE_MODE_REAL_TIME, WNODE_FLAG_TRACED_GUID,
        };
        // Microsoft-Windows-Kernel-File
        let provider = GUID::from_u128(0xedd08927_9cc4_4e65_b970_c2560fb5c289);
        let session_name: Vec<u16> = "TurboRAMCacheLearning"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let props_size = std::mem::size_of::<EVENT_TRACE_PROPERTIES>() + 1024;
        let make_props = || -> Vec<u8> {
            let mut buffer = vec![0u8; props_size];
            unsafe {
                let props = buffer.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES;
                (*props).Wnode.BufferSize = props_size as u32;
                (*props).Wnode.Flags = WNODE_FLAG_TRACED_GUID;
                (*props).Wnode.ClientContext = 1;
                (*props).LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
                (*props).LoggerNameOffset = std::mem::size_of::<EVENT_TRACE_PROPERTIES>() as u32;
            }
            buffer
        };
        unsafe {
            // Stop a stale session from a previous run, if any.
            let mut stale = make_props();
            let _ = ControlTraceW(
                CONTROLTRACE_HANDLE { Value: 0 },
                PCWSTR(session_name.as_ptr()),
                stale.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES,
                EVENT_TRACE_CONTROL_STOP,
            );
            let mut props = make_props();
            let mut handle = CONTROLTRACE_HANDLE { Value: 0 };
            let started = StartTraceW(
                &mut handle,
                PCWSTR(session_name.as_ptr()),
                props.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES,
            );
            if started.0 != 0 {
                return format!(
                    "Learning off (ETW session failed, Windows error {}). Cache still works.",
                    started.0
                );
            }
            // Keywords: CREATE (0x80) + FILENAME (0x10), level Information (4).
            let enabled = EnableTraceEx2(
                handle,
                &provider,
                EVENT_CONTROL_CODE_ENABLE_PROVIDER.0,
                4,
                0x90,
                0,
                0,
                None,
            );
            if enabled.0 != 0 {
                let mut stop_props = make_props();
                let _ = ControlTraceW(
                    handle,
                    PCWSTR::null(),
                    stop_props.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES,
                    EVENT_TRACE_CONTROL_STOP,
                );
                return format!(
                    "Learning off (ETW provider failed, Windows error {}). Cache still works.",
                    enabled.0
                );
            }
        }
        // Consumer thread: record opens under added drives/folders only.
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        *ETW_TX.lock().unwrap() = Some(tx);
        let consumer_state = state.clone();
        std::thread::spawn(move || {
            let mut recent: std::collections::HashMap<String, std::time::Instant> =
                std::collections::HashMap::new();
            while let Ok(path) = rx.recv() {
                let lower = path.to_lowercase();
                let now = std::time::Instant::now();
                if let Some(last) = recent.get(&lower) {
                    if now.duration_since(*last) < Duration::from_secs(10) {
                        continue;
                    }
                }
                recent.insert(lower.clone(), now);
                if recent.len() > 5000 {
                    recent.retain(|_, t| now.duration_since(*t) < Duration::from_secs(60));
                }
                let settings = consumer_state.inner.lock().unwrap().settings.clone();
                let under_source = enabled_sources(&settings)
                    .iter()
                    .any(|(root, _)| lower.starts_with(&root.to_lowercase()));
                if under_source && !is_protected_path(Path::new(&path)) {
                    record_usage(&consumer_state, &path);
                }
            }
        });
        // ETW processing thread (blocks until the session stops).
        std::thread::spawn(move || unsafe {
            let mut name: Vec<u16> = "TurboRAMCacheLearning"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut logfile: EVENT_TRACE_LOGFILEW = std::mem::zeroed();
            logfile.LoggerName = PWSTR(name.as_mut_ptr());
            logfile.Anonymous1.ProcessTraceMode =
                PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
            logfile.Anonymous2.EventRecordCallback = Some(etw_callback);
            let trace = OpenTraceW(&mut logfile);
            if trace.Value != u64::MAX {
                let _ = ProcessTrace(&[trace], None, None);
                let _ = CloseTrace(trace);
            }
        });
        "Learning on (administrator, ETW)".into()
    }
    #[cfg(not(windows))]
    {
        "Learning off (Windows only)".into()
    }
}

fn idle_seconds() -> u64 {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::SystemInformation::GetTickCount;
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
        let mut info = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        if GetLastInputInfo(&mut info).as_bool() {
            return (GetTickCount().wrapping_sub(info.dwTime) / 1000) as u64;
        }
        0
    }
    #[cfg(not(windows))]
    {
        0
    }
}

fn warm_once(state: &AppState, is_refresh: bool) {
    // Capture the generation: if Stop/Release/Remove happens while we
    // load, the generation changes and this pass must not store pins.
    let generation = state.generation.current();
    if is_refresh
        && !pressure_cooldown_elapsed(
            *state.last_pressure_release.lock().unwrap(),
            std::time::Instant::now(),
        )
    {
        return;
    }
    set_background_io();
    let settings = {
        let mut inner = state.inner.lock().unwrap();
        if inner.status.busy {
            return;
        }
        inner.status.busy = true;
        inner.status.progress_done = 0;
        inner.status.progress_total = 0;
        inner.settings.clone()
    };

    let (total_ram, available_ram, _) = ram_info();
    let configured = (settings.cache_gb * 1024.0 * 1024.0 * 1024.0) as u64;
    // Count our own pinned bytes as reusable, otherwise the budget
    // shrinks on every refresh while old files are still pinned.
    let own_pinned = state.inner.lock().unwrap().status.pinned_bytes;
    let limit = safe_budget(
        configured,
        total_ram,
        effective_available(available_ram, own_pinned),
    );
    let config = CacheConfig {
        limit_bytes: limit,
        max_file_bytes: settings.max_file_mb * 1024 * 1024,
        ..CacheConfig::default()
    };

    // Scan/index without holding the mutex. Drives are indexed by
    // metadata only (names+sizes); file contents are never read here.
    let rules = rules_of(&settings);
    let smart = settings.mode != "manual";
    let usage = state.inner.lock().unwrap().usage.clone();
    let now = now_unix();
    let mut candidates = Vec::new();
    let mut excluded = Vec::new();
    let mut indexed_total = 0usize;
    let mut skipped_ssd: Vec<String> = Vec::new();
    let mut source_kinds: Vec<(String, bool)> = Vec::new();
    for (source, is_drive) in enabled_sources(&settings) {
        let kind = drive_kind(&source);
        source_kinds.push((source.clone(), kind != "SSD"));
        if smart && is_drive && kind == "SSD" {
            // Smart skips SSD drives by default: caching helps little.
            skipped_ssd.push(source.clone());
            continue;
        }
        if is_drive {
            let state_for_progress = state.clone();
            let mut found = index_folder(
                &PathBuf::from(&source),
                &config,
                &rules,
                &state.cancel,
                500_000,
                move |count| {
                    if let Ok(mut inner) = state_for_progress.inner.lock() {
                        inner.status.index_files = count;
                        inner.status.smart_line = format!(
                            "Indexing {source}: {count} files found (names and sizes only)..."
                        );
                    }
                },
            );
            indexed_total += found.len();
            candidates.append(&mut found);
        } else {
            let (found, skipped_here) =
                scan_folder_detailed(&PathBuf::from(&source), &config, &UsageTracker::new());
            indexed_total += found.len();
            candidates.extend(found);
            excluded.extend(skipped_here);
        }
    }
    // Score with learned usage; always-keep wins; never-cache is out.
    let mut reasons: std::collections::HashMap<PathBuf, String> = std::collections::HashMap::new();
    candidates.retain(|c| !rules.is_never_cache(&c.path) && !is_protected_path(&c.path));
    for candidate in candidates.iter_mut() {
        let key = candidate.path.to_string_lossy().to_lowercase();
        let entry = usage.get(&key);
        let opens = entry.map(|e| e.opens).unwrap_or(0);
        let last = entry.map(|e| e.last_seen);
        candidate.access_count = opens;
        let is_hdd = source_kinds
            .iter()
            .find(|(root, _)| candidate.path.starts_with(Path::new(root)))
            .map(|(_, hdd)| *hdd)
            .unwrap_or(true);
        candidate.score = smart_score(opens, last, candidate.size, now, is_hdd);
        let reason = if rules.is_always_keep(&candidate.path) {
            candidate.score += 1_000_000.0;
            "Always keep list".to_string()
        } else if opens > 0 {
            format!(
                "Opened {opens} time(s), last {}",
                last.map(|t| format!("{} day(s) ago", now.saturating_sub(t) / 86_400))
                    .unwrap_or_else(|| "unknown".into())
            )
        } else if smart {
            "Smart pick (recent/small file; still learning your habits)".to_string()
        } else {
            "Manual folder/drive you chose".to_string()
        };
        reasons.insert(candidate.path.clone(), reason);
    }
    let history_known = usage.len();
    let (picked, mut skipped) = select_with_skipped(candidates, limit);
    skipped.extend(excluded);
    {
        let mut inner = state.inner.lock().unwrap();
        inner.status.index_files = indexed_total;
        inner.status.mode = settings.mode.clone();
        inner.status.learning_status = learning_status_text(&settings);
        inner.status.is_admin = is_admin();
        inner.status.smart_line = if smart && history_known < 20 {
            format!(
                "Still learning: indexed {indexed_total} files, keeping the most useful in RAM.{}",
                if skipped_ssd.is_empty() {
                    String::new()
                } else {
                    format!(" Skipped SSD drive(s): {}.", skipped_ssd.join(", "))
                }
            )
        } else if smart {
            format!(
                "Smart: keeping your most-used files in RAM ({} learned).{}",
                history_known,
                if skipped_ssd.is_empty() {
                    String::new()
                } else {
                    format!(" Skipped SSD drive(s): {}.", skipped_ssd.join(", "))
                }
            )
        } else {
            "Manual: caching the drives/folders you chose.".to_string()
        };
    }
    let picked_bytes: u64 = picked.iter().map(|f| f.size).sum();
    let top_files: Vec<String> = picked
        .iter()
        .take(10)
        .map(|f| {
            format!(
                "{} ({:.0} MB)",
                f.path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| f.path.display().to_string()),
                f.size as f64 / 1048576.0
            )
        })
        .collect();
    let skipped_files: Vec<String> = skipped
        .iter()
        .take(20)
        .map(|f| {
            format!(
                "{} ({:.0} MB) — {}",
                f.path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| f.path.display().to_string()),
                f.size as f64 / 1048576.0,
                f.reason
            )
        })
        .collect();

    if picked.is_empty() {
        let mut inner = state.inner.lock().unwrap();
        inner.status.busy = false;
        log(
            &mut inner,
            "No files could be cached, or the RAM budget is too small. Check folders and settings.",
        );
        return;
    }

    {
        let mut inner = state.inner.lock().unwrap();
        inner.status.progress_total = picked.len();
        // Release the previous pin set before pinning the new selection,
        // so changed files are unpinned and reloaded fresh.
        inner.pinned.clear();
    }
    #[cfg(windows)]
    raise_working_set_limit(limit);

    let started = std::time::Instant::now();
    let mut pinned: Vec<PinnedFile> = Vec::new();
    let mut fallback_paths: Vec<PathBuf> = Vec::new();
    for (i, file) in picked.iter().enumerate() {
        if state.cancel.load(Ordering::Relaxed) || !state.generation.is_current(generation) {
            break;
        }
        // Folder removed/switched off during loading: skip only its files.
        {
            let inner = state.inner.lock().unwrap();
            let still_enabled = enabled_sources(&inner.settings)
                .iter()
                .any(|(f, _)| file.path.starts_with(Path::new(f)));
            if !still_enabled {
                // Folder switched off/removed during loading: also drop
                // pins already made for it in this pass.
                let still_on = enabled_sources(&inner.settings);
                drop(inner);
                pinned.retain(|pin| {
                    still_on
                        .iter()
                        .any(|(f, _)| pin.path.starts_with(Path::new(f)))
                });
                continue;
            }
        }
        // Smart: pause loading while the HDD is busy with real work.
        if smart && i > 0 && i % 20 == 0 {
            let busy = {
                let mut pdh = state.pdh.lock().unwrap();
                if pdh.is_none() {
                    *pdh = PdhDisk::open();
                }
                pdh.as_ref().and_then(|p| p.sample()).unwrap_or(0.0)
            };
            if busy > 85.0 {
                if let Ok(mut inner) = state.inner.lock() {
                    inner.status.smart_line =
                        format!("HDD is busy ({busy:.0}%), pausing loading for a moment...");
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        }
        match pin_file(&file.path, file.size) {
            Some(p) => pinned.push(p),
            None => fallback_paths.push(file.path.clone()),
        }
        let mut inner = state.inner.lock().unwrap();
        inner.status.progress_done = i + 1;
    }
    // Files that could not be mapped still get read-warmed into standby.
    let warm_report = if fallback_paths.is_empty() {
        None
    } else {
        Some(warm_files(&fallback_paths, &state.cancel, |_, _| {}))
    };
    let elapsed = started.elapsed().as_secs_f64().max(0.001);

    let pin_mode = if pinned.iter().any(|p| p.locked) && fallback_paths.is_empty() {
        "pinned+locked"
    } else if !pinned.is_empty() {
        "pinned (lock limit reached for some files)"
    } else {
        "standby warming only (pinning unavailable)"
    }
    .to_string();

    if !state.generation.is_current(generation) {
        // Stop/Release/Remove happened during loading: drop these pins
        // instead of restoring them.
        drop(pinned);
        let mut inner = state.inner.lock().unwrap();
        inner.status.busy = false;
        log(&mut inner, "Loading cancelled; no files were pinned again.");
        return;
    }
    // Final guard: a folder switched off or removed while loading must
    // not keep pins made earlier in this pass.
    {
        let inner = state.inner.lock().unwrap();
        let still_on = enabled_sources(&inner.settings);
        pinned.retain(|pin| {
            still_on
                .iter()
                .any(|(f, _)| pin.path.starts_with(Path::new(f)))
        });
    }
    let pinned_bytes: u64 = pinned.iter().map(|p| p.size).sum();
    let locked_bytes: u64 = pinned.iter().filter(|p| p.locked).map(|p| p.size).sum();
    {
        let mut inner = state.inner.lock().unwrap();
        inner.status.busy = false;
        inner.status.cached_files =
            pinned.len() + warm_report.as_ref().map(|r| r.files_done).unwrap_or(0);
        inner.status.cached_bytes = picked_bytes;
        inner.status.pinned_files = pinned.len();
        inner.status.pinned_bytes = pinned_bytes;
        inner.status.locked_bytes = locked_bytes;
        inner.status.pin_mode = pin_mode.clone();
        inner.status.last_mb_per_sec = picked_bytes as f64 / 1048576.0 / elapsed;
        inner.status.top_files = top_files;
        inner.status.skipped_files = skipped_files;
        if is_refresh {
            inner.status.refresh_count += 1;
        }
        inner.cached_paths = picked.iter().map(|f| f.path.clone()).collect();
        inner.reasons = reasons.clone();
        let mut most_used: Vec<MostUsed> = picked
            .iter()
            .map(|f| {
                let key = f.path.to_string_lossy().to_lowercase();
                let entry = usage.get(&key);
                MostUsed {
                    path: f.path.to_string_lossy().to_string(),
                    size: f.size,
                    opens: entry.map(|e| e.opens).unwrap_or(0),
                    last_opened: entry
                        .map(|e| format!("{} day(s) ago", now.saturating_sub(e.last_seen) / 86_400))
                        .unwrap_or_else(|| "not learned yet".into()),
                    reason: reasons
                        .get(&f.path)
                        .cloned()
                        .unwrap_or_else(|| "In RAM".into()),
                }
            })
            .collect();
        most_used.sort_by(|a, b| b.opens.cmp(&a.opens));
        most_used.truncate(30);
        inner.status.most_used = most_used;
        inner.status.smart_line = format!(
            "Ready: {} files ({:.0} MB) in RAM. Files not in RAM still open at HDD speed.",
            pinned.len(),
            picked_bytes as f64 / 1048576.0
        );
        inner.pinned = pinned;
        let cached_files = inner.status.cached_files;
        log(
            &mut inner,
            format!(
                "{}: {} file, {:.0} MB ({}){}.",
                if is_refresh { "Refresh" } else { "Cache ready" },
                cached_files,
                picked_bytes as f64 / 1048576.0,
                pin_mode,
                if skipped.is_empty() {
                    String::new()
                } else {
                    format!(", {} files did not fit the budget", skipped.len())
                }
            ),
        );
    }
    // "Ready" notification.
    {
        let handle = state.inner.lock().unwrap().app_handle.clone();
        if let Some(app) = handle {
            use tauri_plugin_notification::NotificationExt;
            let _ = app
                .notification()
                .builder()
                .title("TurboRAM Cache")
                .body(format!(
                    "Ready: {:.0} MB of your files are in RAM.",
                    picked_bytes as f64 / 1048576.0
                ))
                .show();
        }
    }
}

fn worker_loop(state_clone: AppState, rx: std::sync::mpsc::Receiver<()>, wait_first_wake: bool) {
    let mut first = true;
    if wait_first_wake {
        // Smart auto-start waits for the idle watcher to wake us.
        let _ = rx.recv();
        while rx.try_recv().is_ok() {}
    }
    loop {
        let running = state_clone.inner.lock().unwrap().status.running;
        if running {
            warm_once(&state_clone, !first);
            first = false;
            // Internal refresh every 10 minutes, or wake immediately.
            let _ = rx.recv_timeout(Duration::from_secs(600));
            while rx.try_recv().is_ok() {}
        } else {
            let _ = rx.recv();
            while rx.try_recv().is_ok() {}
        }
    }
}

#[tauri::command]
fn start_cache(state: State<AppState>) {
    start_cache_inner(&state, false);
}

fn start_cache_inner(state: &AppState, wait_for_idle: bool) {
    {
        let mut inner = state.inner.lock().unwrap();
        if enabled_sources(&inner.settings).is_empty() {
            log(
                &mut inner,
                "Add a drive or folder first (and switch it on).",
            );
            inner.status.smart_line = "Add a drive (for example H:) or a folder to begin.".into();
            return;
        }
        inner.status.running = true;
        inner.status.paused = false;
        log(&mut inner, "Cache starting...");
    }
    if wait_for_idle {
        // Smart auto-start: reload gently once the PC is idle
        // (no input for 20s), but never wait more than 3 minutes.
        let state_clone = state.clone();
        std::thread::spawn(move || {
            let started = std::time::Instant::now();
            while idle_seconds() < 20 && started.elapsed() < Duration::from_secs(180) {
                if !state_clone.inner.lock().unwrap().status.running {
                    return;
                }
                std::thread::sleep(Duration::from_secs(5));
            }
            wake_worker(&state_clone);
        });
        // Worker still starts below; it checks running and loads.
        // To keep the idle promise, delay the first wake:
        setup_watcher(state);
        if state.worker_running.swap(true, Ordering::SeqCst) {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        *state.wake_tx.lock().unwrap() = Some(tx);
        let state_clone = state.clone();
        std::thread::spawn(move || worker_loop(state_clone, rx, true));
        return;
    }
    state.cancel.store(false, Ordering::Relaxed);
    setup_watcher(state);
    wake_worker(state);
    // Exactly one worker thread, woken by channel messages (no polling),
    // so Stop -> Start loads at once.
    if state.worker_running.swap(true, Ordering::SeqCst) {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    *state.wake_tx.lock().unwrap() = Some(tx);
    let state_clone = state.clone();
    std::thread::spawn(move || worker_loop(state_clone, rx, false));
}

/// Reload only the files that changed: unpin them, then pin the new
/// version if it is still eligible and fits the remaining budget.
fn reload_changed_files(state: &AppState, changed: Vec<PathBuf>) {
    let generation = state.generation.current();
    let (settings, running) = {
        let inner = state.inner.lock().unwrap();
        (inner.settings.clone(), inner.status.running)
    };
    if !running {
        return;
    }
    let config = CacheConfig {
        max_file_bytes: settings.max_file_mb * 1024 * 1024,
        ..CacheConfig::default()
    };
    let mut reloaded = 0usize;
    for path in changed {
        if !state.generation.is_current(generation) {
            return;
        }
        // Unpin the old version first so updates are never blocked.
        {
            let mut inner = state.inner.lock().unwrap();
            inner.pinned.retain(|p| p.path != path);
        }
        let size = match std::fs::metadata(&path) {
            Ok(m) if m.is_file() => m.len(),
            _ => continue,
        };
        if cache_engine::is_excluded(&path, size, &config)
            || rules_of(&settings).is_never_cache(&path)
            || is_protected_path(&path)
        {
            continue;
        }
        let budget = (settings.cache_gb * 1024.0 * 1024.0 * 1024.0) as u64;
        let current = state.inner.lock().unwrap().status.pinned_bytes;
        if current + size > budget {
            continue;
        }
        if let Some(pinned) = pin_file(&path, size) {
            if !state.generation.is_current(generation) {
                return;
            }
            let mut inner = state.inner.lock().unwrap();
            inner.pinned.push(pinned);
            reloaded += 1;
        }
    }
    // Refresh pinned totals from the real pin list.
    let mut inner = state.inner.lock().unwrap();
    inner.status.pinned_files = inner.pinned.len();
    inner.status.pinned_bytes = inner.pinned.iter().map(|p| p.size).sum();
    inner.status.locked_bytes = inner
        .pinned
        .iter()
        .filter(|p| p.locked)
        .map(|p| p.size)
        .sum();
    if reloaded > 0 {
        log(
            &mut inner,
            format!("Reloaded {reloaded} changed file(s) into RAM."),
        );
    }
}

/// Watch selected folders. Changed files are queued (never lost while
/// busy), debounced until they stop changing, then reloaded one by one.
fn setup_watcher(state: &AppState) {
    use notify::{RecursiveMode, Watcher};
    let folders: Vec<String> = enabled_sources(&state.inner.lock().unwrap().settings)
        .into_iter()
        .map(|(path, _)| path)
        .collect();
    let state_clone = state.clone();
    let (tx, rx) = std::sync::mpsc::channel::<Vec<PathBuf>>();
    let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        match res {
            Ok(event) => {
                if event.kind.is_modify() || event.kind.is_create() || event.kind.is_remove() {
                    let _ = tx.send(event.paths);
                }
            }
            Err(_) => {
                // Watcher overflow/error (e.g. drive unplugged): ask for
                // a full rescan by sending an empty marker path list.
                let _ = tx.send(vec![PathBuf::from("__rescan__")]);
            }
        }
    });
    if let Ok(mut watcher) = watcher {
        for folder in &folders {
            let _ = watcher.watch(Path::new(folder), RecursiveMode::Recursive);
        }
        *state.watcher.lock().unwrap() = Some(watcher);
        std::thread::spawn(move || {
            let mut pending: Vec<PathBuf> = Vec::new();
            while let Ok(paths) = rx.recv() {
                pending.extend(paths);
                // Wait until changes stop for 3 seconds (updates burst).
                loop {
                    match rx.recv_timeout(Duration::from_secs(3)) {
                        Ok(more) => pending.extend(more),
                        Err(_) => break,
                    }
                }
                pending.sort();
                pending.dedup();
                let changed = std::mem::take(&mut pending);
                if changed.iter().any(|p| p.to_string_lossy() == "__rescan__") {
                    {
                        let mut inner = state_clone.inner.lock().unwrap();
                        log(
                            &mut inner,
                            "Folder watcher reported an error (drive unplugged or too many changes). Rescanning.",
                        );
                    }
                    wake_worker(&state_clone);
                    continue;
                }
                // If a load is in progress, wait for it; events stay queued.
                while state_clone.inner.lock().unwrap().status.busy {
                    std::thread::sleep(Duration::from_millis(500));
                }
                reload_changed_files(&state_clone, changed);
            }
        });
    }
}

#[tauri::command]
fn stop_cache(state: State<AppState>) {
    stop_cache_inner(&state);
}

fn stop_cache_inner(state: &AppState) {
    state.generation.bump();
    state.cancel.store(true, Ordering::Relaxed);
    let mut inner = state.inner.lock().unwrap();
    inner.status.running = false;
    inner.pinned.clear();
    inner.status.pinned_files = 0;
    inner.status.pinned_bytes = 0;
    inner.status.locked_bytes = 0;
    inner.status.cached_files = 0;
    inner.status.cached_bytes = 0;
    inner.cached_paths.clear();
    log(&mut inner, "Cache stopped and RAM released.");
}

/// Release every pinned mapping immediately, so games/software can
/// update, truncate or delete their files without interference.
#[tauri::command]
fn release_all(state: State<AppState>) {
    state.generation.bump();
    state.cancel.store(true, Ordering::Relaxed);
    let mut inner = state.inner.lock().unwrap();
    inner.status.running = false;
    inner.pinned.clear();
    inner.status.pinned_files = 0;
    inner.status.pinned_bytes = 0;
    inner.status.locked_bytes = 0;
    inner.status.cached_files = 0;
    inner.status.cached_bytes = 0;
    inner.cached_paths.clear();
    log(
        &mut inner,
        "All pinned files released. Games and software can update now.",
    );
}

#[tauri::command]
fn clear_cache(state: State<AppState>) {
    state.generation.bump();
    state.cancel.store(true, Ordering::Relaxed);
    let mut inner = state.inner.lock().unwrap();
    inner.status.running = false;
    inner.status.cached_files = 0;
    inner.status.cached_bytes = 0;
    inner.status.refresh_count = 0;
    inner.pinned.clear();
    inner.status.pinned_files = 0;
    inner.status.pinned_bytes = 0;
    inner.status.locked_bytes = 0;
    inner.cached_paths.clear();
    log(
        &mut inner,
        "Cache cleared. Windows will release standby RAM as needed.",
    );
}

#[derive(Serialize)]
struct BenchmarkResult {
    file: String,
    size_mb: f64,
    first_mb_per_sec: f64,
    warm_mb_per_sec: f64,
}

/// Read a file bypassing the OS cache (FILE_FLAG_NO_BUFFERING) with a
/// sector-aligned buffer, so the "disk" number is really from disk.
#[cfg(windows)]
fn read_unbuffered(path: &Path) -> std::io::Result<(u64, Duration)> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, GENERIC_READ};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, ReadFile, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_NO_BUFFERING,
        FILE_FLAG_SEQUENTIAL_SCAN, FILE_SHARE_READ, OPEN_EXISTING,
    };
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let file = CreateFileW(
            PCWSTR(wide.as_ptr()),
            GENERIC_READ.0,
            FILE_SHARE_READ,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_NO_BUFFERING | FILE_FLAG_SEQUENTIAL_SCAN,
            None,
        )
        .map_err(|e| std::io::Error::from_raw_os_error(e.code().0))?;
        // 1 MiB buffer aligned to 4096 via a Vec<u64> backing store.
        let mut backing = vec![0u64; 1024 * 1024 / 8];
        let buffer = std::slice::from_raw_parts_mut(backing.as_mut_ptr() as *mut u8, 1024 * 1024);
        let started = std::time::Instant::now();
        let mut total: u64 = 0;
        loop {
            let mut read: u32 = 0;
            let ok = ReadFile(file, Some(&mut *buffer), Some(&mut read), None);
            match ok {
                Ok(()) if read > 0 => total += read as u64,
                _ => break,
            }
        }
        let elapsed = started.elapsed();
        let _ = CloseHandle(file);
        Ok((total, elapsed))
    }
}

#[cfg(not(windows))]
fn read_unbuffered(path: &Path) -> std::io::Result<(u64, Duration)> {
    benchmark_read(path)
}

#[tauri::command]
async fn benchmark(state: State<'_, AppState>) -> Result<BenchmarkResult, String> {
    let path = {
        let inner = state.inner.lock().unwrap();
        inner
            .cached_paths
            .iter()
            .max_by_key(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
            .cloned()
            .ok_or("Start the cache first, then run the speed test.")?
    };
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        // Disk first (unbuffered, bypasses cache), then RAM (normal read).
        let (bytes, disk) = read_unbuffered(&path).map_err(|e| e.to_string())?;
        let (_, ram) = benchmark_read(&path).map_err(|e| e.to_string())?;
        let mb = bytes as f64 / 1048576.0;
        {
            let mut inner = state.inner.lock().unwrap();
            inner.status.last_speed_test = format!(
                "disk {:.0} MB/s, RAM {:.0} MB/s",
                mb / disk.as_secs_f64().max(0.001),
                mb / ram.as_secs_f64().max(0.001)
            );
        }
        Ok(BenchmarkResult {
            file: path.to_string_lossy().to_string(),
            size_mb: mb,
            first_mb_per_sec: mb / disk.as_secs_f64().max(0.001),
            warm_mb_per_sec: mb / ram.as_secs_f64().max(0.001),
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Serialize)]
struct UpdateInfo {
    current: String,
    latest: String,
    update_available: bool,
    url: String,
    message: String,
}

fn parse_version(text: &str) -> Vec<u64> {
    text.trim()
        .trim_start_matches('v')
        .split('.')
        .map(|part| {
            part.chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse::<u64>()
                .unwrap_or(0)
        })
        .collect()
}

fn version_is_newer(latest: &str, current: &str) -> bool {
    let mut a = parse_version(latest);
    let mut b = parse_version(current);
    let len = a.len().max(b.len());
    a.resize(len, 0);
    b.resize(len, 0);
    a > b
}

/// Update check runs in Rust (the webview CSP does not allow it).
#[tauri::command]
async fn check_update() -> Result<UpdateInfo, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let current = env!("CARGO_PKG_VERSION").to_string();
        let response = ureq::get(
            "https://api.github.com/repos/thisishpprinter-ux/turboram-cache/releases/latest",
        )
        .set("User-Agent", "TurboRAM-Cache")
        .call()
        .map_err(|e| format!("Could not check for updates: {e}"))?;
        let json: serde_json::Value = response
            .into_json()
            .map_err(|e| format!("Could not read the update reply: {e}"))?;
        let latest = json["tag_name"]
            .as_str()
            .unwrap_or("")
            .trim_start_matches('v')
            .to_string();
        let url = json["html_url"].as_str().unwrap_or("").to_string();
        let update_available = version_is_newer(&latest, &current);
        let message = if update_available {
            format!("Version {latest} is available. You have {current}.")
        } else {
            format!("You are on the latest version ({current}).")
        };
        Ok(UpdateInfo {
            current,
            latest,
            update_available,
            url,
            message,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Serialize)]
struct FolderStat {
    path: String,
    enabled: bool,
    size_bytes: u64,
    in_ram_bytes: u64,
    files_in_ram: usize,
    status: String,
    is_drive: bool,
    kind: String,
    total_bytes: u64,
    free_bytes: u64,
}

fn folder_size(root: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                if let Ok(meta) = entry.metadata() {
                    if meta.is_dir() {
                        stack.push(entry.path());
                    } else {
                        total += meta.len();
                    }
                }
            }
        }
    }
    total
}

#[tauri::command]
async fn folder_stats(state: State<'_, AppState>) -> Result<Vec<FolderStat>, String> {
    let (settings, pinned, running) = {
        let inner = state.inner.lock().unwrap();
        (
            inner.settings.clone(),
            inner
                .pinned
                .iter()
                .map(|p| (p.path.clone(), p.size))
                .collect::<Vec<_>>(),
            inner.status.running,
        )
    };
    tauri::async_runtime::spawn_blocking(move || {
        let disks = sysinfo::Disks::new_with_refreshed_list();
        let mut entries: Vec<(String, bool, bool)> = settings
            .drives
            .iter()
            .map(|d| {
                (
                    d.clone(),
                    true,
                    !settings
                        .disabled_drives
                        .iter()
                        .any(|x| x.eq_ignore_ascii_case(d)),
                )
            })
            .collect();
        entries.extend(settings.folders.iter().map(|f| {
            (
                f.clone(),
                false,
                !settings
                    .disabled_folders
                    .iter()
                    .any(|x| x.eq_ignore_ascii_case(f)),
            )
        }));
        entries
            .iter()
            .map(|(path, is_drive, enabled)| {
                let root = PathBuf::from(path);
                let in_ram: Vec<u64> = pinned
                    .iter()
                    .filter(|(p, _)| p.starts_with(&root))
                    .map(|(_, size)| *size)
                    .collect();
                let disk = disks.iter().find(|d| {
                    path.to_lowercase()
                        .starts_with(&d.mount_point().to_string_lossy().to_lowercase())
                });
                FolderStat {
                    path: path.clone(),
                    enabled: *enabled,
                    // For a whole drive, do not walk it here (slow);
                    // total/free come from the disk itself.
                    size_bytes: if *is_drive {
                        disk.map(|d| d.total_space()).unwrap_or(0)
                    } else {
                        folder_size(&root)
                    },
                    in_ram_bytes: in_ram.iter().sum(),
                    files_in_ram: in_ram.len(),
                    status: if !root.exists() {
                        "Not found".into()
                    } else if !in_ram.is_empty() {
                        "In RAM".into()
                    } else if running && *enabled {
                        "Waiting".into()
                    } else {
                        "Ready".into()
                    },
                    is_drive: *is_drive,
                    kind: drive_kind(path),
                    total_bytes: disk.map(|d| d.total_space()).unwrap_or(0),
                    free_bytes: disk.map(|d| d.available_space()).unwrap_or(0),
                }
            })
            .collect()
    })
    .await
    .map_err(|e| e.to_string())
}

#[derive(Serialize)]
struct Metrics {
    cpu_percent: f32,
    ram_percent: f32,
    ram_used: u64,
    ram_total: u64,
    disk_read_mb_s: Option<f64>,
    disk_write_mb_s: Option<f64>,
    disk_active_percent: Option<f64>,
}

/// PDH query for \PhysicalDisk(_Total)\% Disk Time (English counter
/// name, so it works on any Windows language). Handles are plain
/// integers; the query is only touched under its Mutex.
struct PdhDisk {
    query: isize,
    counter: isize,
}
unsafe impl Send for PdhDisk {}

impl PdhDisk {
    fn open() -> Option<Self> {
        #[cfg(windows)]
        unsafe {
            use windows::core::PCWSTR;
            use windows::Win32::System::Performance::{
                PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhOpenQueryW,
            };
            let mut query: isize = 0;
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                return None;
            }
            let path: Vec<u16> = "\\PhysicalDisk(_Total)\\% Disk Time"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut counter: isize = 0;
            if PdhAddEnglishCounterW(query, PCWSTR(path.as_ptr()), 0, &mut counter) != 0 {
                let _ = PdhCloseQuery(query);
                return None;
            }
            // First collect primes the rate counter.
            let _ = PdhCollectQueryData(query);
            Some(Self { query, counter })
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    fn sample(&self) -> Option<f64> {
        #[cfg(windows)]
        unsafe {
            use windows::Win32::System::Performance::{
                PdhCollectQueryData, PdhGetFormattedCounterValue, PDH_FMT_COUNTERVALUE,
                PDH_FMT_DOUBLE,
            };
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let mut value = PDH_FMT_COUNTERVALUE::default();
            if PdhGetFormattedCounterValue(self.counter, PDH_FMT_DOUBLE, None, &mut value) != 0 {
                return None;
            }
            if value.CStatus != 0 {
                return None;
            }
            Some(value.Anonymous.doubleValue.clamp(0.0, 100.0))
        }
        #[cfg(not(windows))]
        {
            None
        }
    }
}

/// Live metrics for the dashboard graphs. Async + spawn_blocking so the
/// 200 ms CPU sample never blocks the UI thread. Disk active % comes
/// from PDH; None means "Not available" on this PC.
#[tauri::command]
async fn get_metrics(state: State<'_, AppState>) -> Result<Metrics, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut sys = System::new();
        sys.refresh_cpu_usage();
        std::thread::sleep(Duration::from_millis(200));
        sys.refresh_cpu_usage();
        sys.refresh_memory();
        let disks = sysinfo::Disks::new_with_refreshed_list();
        let read: u64 = disks.iter().map(|d| d.usage().total_read_bytes).sum();
        let written: u64 = disks.iter().map(|d| d.usage().total_written_bytes).sum();
        let now = std::time::Instant::now();
        let (disk_read_mb_s, disk_write_mb_s) = {
            let mut prev = state.disk_prev.lock().unwrap();
            let result = match *prev {
                Some((pr, pw, pt)) => {
                    let secs = now.duration_since(pt).as_secs_f64().max(0.001);
                    (
                        Some(read.saturating_sub(pr) as f64 / secs / 1048576.0),
                        Some(written.saturating_sub(pw) as f64 / secs / 1048576.0),
                    )
                }
                None => (None, None),
            };
            *prev = Some((read, written, now));
            result
        };
        let disk_active_percent = {
            let mut pdh = state.pdh.lock().unwrap();
            if pdh.is_none() {
                *pdh = PdhDisk::open();
            }
            pdh.as_ref().and_then(|p| p.sample())
        };
        Metrics {
            cpu_percent: sys.global_cpu_usage(),
            ram_percent: if sys.total_memory() > 0 { sys.used_memory() as f32 / sys.total_memory() as f32 * 100.0 } else { 0.0 },
            ram_used: sys.used_memory(),
            ram_total: sys.total_memory(),
            disk_read_mb_s,
            disk_write_mb_s,
            disk_active_percent,
        }
    })
    .await
    .map_err(|e| e.to_string())
}

#[derive(Serialize)]
struct BoostResult {
    processes_trimmed: usize,
    available_before_mb: f64,
    available_after_mb: f64,
    message: String,
}

const SYSTEM_PROCESSES: &[&str] = &[
    "system",
    "registry",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "lsass.exe",
    "svchost.exe",
    "dwm.exe",
    "explorer.exe",
    "fontdrvhost.exe",
    "sihost.exe",
    "taskhostw.exe",
    "ctfmon.exe",
    "conhost.exe",
    "audiodg.exe",
    "spoolsv.exe",
    "searchindexer.exe",
    "msmpeng.exe",
    "securityhealthservice.exe",
];

/// PIDs that own a visible, non-minimized window: never trimmed.
#[cfg(windows)]
fn visible_window_pids() -> std::collections::HashSet<u32> {
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    };
    let mut pids = std::collections::HashSet::new();
    unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let pids = &mut *(lparam.0 as *mut std::collections::HashSet<u32>);
        if IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid != 0 {
                pids.insert(pid);
            }
        }
        BOOL(1)
    }
    unsafe {
        let _ = EnumWindows(Some(callback), LPARAM(&mut pids as *mut _ as isize));
    }
    pids
}

/// Manual RAM Boost: trim working sets of background apps only.
/// Skips system processes, this app, apps with a visible window, and
/// every child process of those apps. Reports measured RAM.
#[tauri::command]
async fn ram_boost(state: State<'_, AppState>) -> Result<BoostResult, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (_, available_before, _) = ram_info();
        #[cfg(windows)]
        let visible = visible_window_pids();
        #[cfg(not(windows))]
        let visible = std::collections::HashSet::<u32>::new();
        let mut sys = System::new();
        sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
        // Protect visible apps AND all their child processes.
        let parents: std::collections::HashMap<u32, u32> = sys
            .processes()
            .iter()
            .filter_map(|(pid, process)| {
                process.parent().map(|parent| (pid.as_u32(), parent.as_u32()))
            })
            .collect();
        let visible = protected_pids(&visible, &parents);
        let own_pid = std::process::id();
        let mut trimmed = 0usize;
        for (pid, process) in sys.processes() {
            let name = process.name().to_string_lossy().to_lowercase();
            if pid.as_u32() == own_pid
                || visible.contains(&pid.as_u32())
                || SYSTEM_PROCESSES.contains(&name.as_str())
                || process.memory() < 20 * 1024 * 1024
            {
                continue;
            }
            #[cfg(windows)]
            {
                use windows::Win32::Foundation::{CloseHandle, HANDLE};
                use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
                use windows::Win32::System::Threading::{
                    OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_SET_QUOTA,
                };
                unsafe {
                    if let Ok(handle) = OpenProcess(
                        PROCESS_SET_QUOTA | PROCESS_QUERY_INFORMATION,
                        false,
                        pid.as_u32(),
                    ) {
                        if EmptyWorkingSet(handle).is_ok() {
                            trimmed += 1;
                        }
                        let _ = CloseHandle(HANDLE(handle.0));
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(500));
        let (_, available_after, _) = ram_info();
        let message = format!(
            "RAM Boost trimmed {trimmed} background app(s). Available RAM: {:.0} MB -> {:.0} MB. Other apps may be briefly slower when you return to them.",
            available_before as f64 / 1048576.0,
            available_after as f64 / 1048576.0
        );
        {
            let mut inner = state.inner.lock().unwrap();
            log(&mut inner, message.clone());
        }
        BoostResult {
            processes_trimmed: trimmed,
            available_before_mb: available_before as f64 / 1048576.0,
            available_after_mb: available_after as f64 / 1048576.0,
            message,
        }
    })
    .await
    .map_err(|e| e.to_string())
}

fn sanitize_path(path: &str) -> String {
    // Remove the user name from paths like C:\Users\<name>\...
    let mut parts: Vec<&str> = path.split('\\').collect();
    for i in 0..parts.len().saturating_sub(1) {
        if parts[i].eq_ignore_ascii_case("users") {
            parts[i + 1] = "<user>";
        }
    }
    parts.join("\\")
}

/// Plain-text report for bug reports. No user name in paths.
#[tauri::command]
fn copy_report(state: State<AppState>) -> String {
    let inner = state.inner.lock().unwrap();
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let disk_types: Vec<String> = disks.iter().map(|d| format!("{:?}", d.kind())).collect();
    let errors: Vec<&String> = inner
        .status
        .log
        .iter()
        .filter(|l| {
            let lower = l.to_lowercase();
            lower.contains("fail") || lower.contains("error") || lower.contains("warning")
        })
        .collect();
    format!(
        "TurboRAM Cache v{}\nWindows: {} {}\nRAM: {:.1} GB total, {:.1} GB available\nDisk types: {}\nMode: {}, learning: {}\nCache budget: {:.1} GB\nDrives/folders:\n{}\nAlways keep: {}\nNever cache: {}\nPinned: {} files, {:.0} MB (locked {:.0} MB, {})\nLast speed test: {}\nRecent warnings/errors:\n{}",
        env!("CARGO_PKG_VERSION"),
        System::name().unwrap_or_else(|| "Windows".into()),
        System::os_version().unwrap_or_default(),
        inner.status.total_ram as f64 / 1073741824.0,
        inner.status.free_ram as f64 / 1073741824.0,
        disk_types.join(", "),
        inner.settings.mode,
        inner.status.learning_status,
        inner.settings.cache_gb,
        enabled_sources(&inner.settings)
            .iter()
            .map(|(f, is_drive)| {
                format!(
                    "  - {} ({}{})",
                    sanitize_path(f),
                    if *is_drive { "drive " } else { "" },
                    drive_kind(f)
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        inner.settings.always_keep.join(", "),
        inner.settings.never_cache.join(", "),
        inner.status.pinned_files,
        inner.status.pinned_bytes as f64 / 1048576.0,
        inner.status.locked_bytes as f64 / 1048576.0,
        inner.status.pin_mode,
        if inner.status.last_speed_test.is_empty() {
            "not run yet".to_string()
        } else {
            inner.status.last_speed_test.clone()
        },
        if errors.is_empty() {
            "  none".to_string()
        } else {
            errors
                .iter()
                .map(|e| format!("  - {}", sanitize_path(e)))
                .collect::<Vec<_>>()
                .join("\n")
        }
    )
}

/// Memory-pressure protection: release pins quickly when RAM is tight,
/// then wait (cooldown) before pinning again.
fn monitor_loop(state: AppState) {
    loop {
        std::thread::sleep(Duration::from_secs(5));
        // Drive unplugged/ejected: release its handles at once.
        {
            let sources = enabled_sources(&state.inner.lock().unwrap().settings);
            let missing: Vec<String> = sources
                .into_iter()
                .map(|(path, _)| path)
                .filter(|path| !Path::new(path).exists())
                .collect();
            if !missing.is_empty() {
                let mut inner = state.inner.lock().unwrap();
                let before = inner.pinned.len();
                for path in &missing {
                    let root = PathBuf::from(path);
                    inner.pinned.retain(|p| !p.path.starts_with(&root));
                    inner.cached_paths.retain(|p| !p.starts_with(&root));
                }
                if inner.pinned.len() != before {
                    refresh_pin_totals(&mut inner);
                    log(
                        &mut inner,
                        format!(
                            "Drive/folder disappeared ({}), its RAM was released.",
                            missing.join(", ")
                        ),
                    );
                }
            }
        }
        let (total_ram, available_ram, _) = ram_info();
        let reserve = ((total_ram as f64 * 0.10) as u64).max(512 * 1024 * 1024);
        if available_ram < reserve {
            let mut inner = state.inner.lock().unwrap();
            if !inner.pinned.is_empty() {
                inner.pinned.clear();
                inner.status.pinned_files = 0;
                inner.status.pinned_bytes = 0;
                inner.status.locked_bytes = 0;
                *state.last_pressure_release.lock().unwrap() = Some(std::time::Instant::now());
                log(
                    &mut inner,
                    "Memory pressure is high, so the pinned cache was released. It will reload after a short wait.",
                );
            }
        }
    }
}

pub fn run() {
    let state = AppState {
        inner: Arc::new(Mutex::new(Inner {
            settings: Settings::default(),
            status: Status::default(),
            cached_paths: Vec::new(),
            pinned: Vec::new(),
            reasons: std::collections::HashMap::new(),
            usage: std::collections::HashMap::new(),
            app_handle: None,
        })),
        cancel: Arc::new(AtomicBool::new(false)),
        config_path: Arc::new(Mutex::new(None)),
        worker_running: Arc::new(AtomicBool::new(false)),
        watcher: Arc::new(Mutex::new(None)),
        generation: Arc::new(Generation::new()),
        last_pressure_release: Arc::new(Mutex::new(None)),
        wake_tx: Arc::new(Mutex::new(None)),
        disk_prev: Arc::new(Mutex::new(None)),
        pdh: Arc::new(Mutex::new(None)),
        usage_path: Arc::new(Mutex::new(None)),
    };
    let setup_state = state.clone();

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--minimized"]),
        ))
        .manage(state)
        .invoke_handler(tauri::generate_handler![
            get_status,
            get_settings,
            save_settings,
            add_folder,
            remove_folder,
            start_cache,
            stop_cache,
            clear_cache,
            release_all,
            benchmark,
            check_update,
            folder_stats,
            set_folder_enabled,
            get_metrics,
            ram_boost,
            copy_report,
            add_drive,
            set_drive_enabled,
            remove_drive,
            set_mode,
            pause_cache,
            resume_cache,
            add_rule,
            remove_rule,
            restart_as_admin
        ])
        .setup(move |app| {
            setup_state.inner.lock().unwrap().app_handle = Some(app.handle().clone());
            // Load saved settings + learned usage history.
            if let Ok(dir) = app.path().app_config_dir() {
                let path = dir.join("settings.json");
                *setup_state.config_path.lock().unwrap() = Some(path.clone());
                if let Ok(text) = std::fs::read_to_string(&path) {
                    if let Ok(settings) = serde_json::from_str::<Settings>(&text) {
                        setup_state.inner.lock().unwrap().settings = settings;
                    }
                }
                let usage_path = dir.join("usage.json");
                *setup_state.usage_path.lock().unwrap() = Some(usage_path.clone());
                if let Ok(text) = std::fs::read_to_string(&usage_path) {
                    if let Ok(usage) = serde_json::from_str::<
                        std::collections::HashMap<String, UsageEntrySer>,
                    >(&text)
                    {
                        // Forget files not opened for 90 days.
                        let records: Vec<UsageRecord> = usage
                            .into_iter()
                            .map(|(path, e)| UsageRecord {
                                path: PathBuf::from(path),
                                opens: e.opens,
                                last_seen_unix: e.last_seen,
                            })
                            .collect();
                        let kept = prune_usage(records, now_unix(), 90);
                        let mut inner = setup_state.inner.lock().unwrap();
                        inner.usage = kept
                            .into_iter()
                            .map(|r| {
                                (
                                    r.path.to_string_lossy().to_string(),
                                    UsageEntrySer {
                                        opens: r.opens,
                                        last_seen: r.last_seen_unix,
                                    },
                                )
                            })
                            .collect();
                    }
                }
            }
            {
                let status = start_etw_learning(&setup_state);
                let mut inner = setup_state.inner.lock().unwrap();
                inner.status.learning_status = status.clone();
                inner.status.is_admin = is_admin();
                inner.status.mode = inner.settings.mode.clone();
                log(&mut inner, status);
            }
            {
                let mut inner = setup_state.inner.lock().unwrap();
                log(&mut inner, "TurboRAM Cache v0.7.0 ready.");
            }
            // Honor --minimized (used by autostart): start in the tray.
            if std::env::args().any(|a| a == "--minimized") {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.hide();
                }
            }

            // System tray.
            let open = MenuItem::with_id(app, "open", "Open", true, None::<&str>)?;
            let start = MenuItem::with_id(app, "start", "Start Cache", true, None::<&str>)?;
            let stop = MenuItem::with_id(app, "stop", "Stop", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Exit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &start, &stop, &quit])?;
            let tray_state = setup_state.clone();
            let mut tray = TrayIconBuilder::new().menu(&menu);
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.tooltip("TurboRAM Cache")
                .on_tray_icon_event(|tray, event| {
                    if let tauri::tray::TrayIconEvent::Click {
                        button: tauri::tray::MouseButton::Left,
                        button_state: tauri::tray::MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        if let Some(panel) = app.get_webview_window("tray") {
                            if panel.is_visible().unwrap_or(false) {
                                let _ = panel.hide();
                            } else {
                                if let Ok(Some(monitor)) = panel.primary_monitor() {
                                    let scale = monitor.scale_factor();
                                    let area = monitor.work_area();
                                    let panel_size =
                                        panel.outer_size().unwrap_or(tauri::PhysicalSize::new(
                                            (300.0 * scale) as u32,
                                            (340.0 * scale) as u32,
                                        ));
                                    let margin = (12.0 * scale) as i32;
                                    let x = area.position.x + area.size.width as i32
                                        - panel_size.width as i32
                                        - margin;
                                    let y = area.position.y + area.size.height as i32
                                        - panel_size.height as i32
                                        - margin;
                                    let _ = panel.set_position(tauri::PhysicalPosition::new(
                                        x.max(0),
                                        y.max(0),
                                    ));
                                }
                                let _ = panel.show();
                                let _ = panel.set_focus();
                            }
                        }
                    }
                })
                .on_menu_event(move |app, event| match event.id.as_ref() {
                    "open" => {
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.show();
                            let _ = window.set_focus();
                        }
                    }
                    "start" => start_cache_inner(&tray_state, false),
                    "stop" => stop_cache_inner(&tray_state),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .build(app)?;

            // Auto-cache on launch when configured.
            let (should_auto, smart_mode) = {
                let inner = setup_state.inner.lock().unwrap();
                (
                    inner.settings.auto_cache && !enabled_sources(&inner.settings).is_empty(),
                    inner.settings.mode != "manual",
                )
            };
            if should_auto {
                // Smart reloads gently when idle after restart/boot.
                start_cache_inner(&setup_state, smart_mode);
            }
            // Background monitor: memory-pressure protection.
            let monitor_state = setup_state.clone();
            std::thread::spawn(move || monitor_loop(monitor_state));
            Ok(())
        })
        .on_window_event(|window, event| {
            match event {
                WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    let _ = window.hide();
                }
                // Tray panel hides when it loses focus.
                WindowEvent::Focused(false) if window.label() == "tray" => {
                    let _ = window.hide();
                }
                _ => {}
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running TurboRAM Cache");
}
