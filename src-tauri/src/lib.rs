use cache_engine::{
    benchmark_read, is_dangerous_folder, profile_preset, safe_budget, scan_folder,
    select_with_skipped, warm_files, CacheConfig, UsageTracker,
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
    pub game_mode: bool,
    pub etw_learning: bool,
    pub language: String,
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
            game_mode: false,
            etw_learning: false,
            language: "bn".into(),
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
    pub game_detected: String,
    pub pinned_files: usize,
    pub pinned_bytes: u64,
    pub locked_bytes: u64,
    pub pin_mode: String,
    pub progress_done: usize,
    pub progress_total: usize,
    pub etw_status: String,
    pub opened_pinned: Option<String>,
    pub log: Vec<String>,
}

struct Inner {
    settings: Settings,
    status: Status,
    cached_paths: Vec<PathBuf>,
    tracker: UsageTracker,
    pinned: Vec<PinnedFile>,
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
        use windows::Win32::System::ProcessStatus::{
            GetPerformanceInfo, PERFORMANCE_INFORMATION,
        };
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

/// Save usage history next to settings.json so learning survives restarts.
fn save_tracker(state: &AppState) {
    let rows = state.inner.lock().unwrap().tracker.export();
    if let Some(path) = state.config_path.lock().unwrap().clone() {
        let history = path.with_file_name("usage-history.json");
        if let Ok(json) = serde_json::to_string(&rows) {
            let _ = std::fs::write(history, json);
        }
    }
}

fn load_tracker(state: &AppState) {
    if let Some(path) = state.config_path.lock().unwrap().clone() {
        let history = path.with_file_name("usage-history.json");
        if let Ok(text) = std::fs::read_to_string(history) {
            if let Ok(rows) = serde_json::from_str::<Vec<(String, u32, u64)>>(&text) {
                let mut inner = state.inner.lock().unwrap();
                inner.tracker.import(rows);
                inner
                    .tracker
                    .prune(Duration::from_secs(90 * 24 * 3600));
            }
        }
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
    inner.status.clone()
}

#[tauri::command]
fn get_settings(state: State<AppState>) -> Settings {
    state.inner.lock().unwrap().settings.clone()
}

#[tauri::command]
fn save_settings(state: State<AppState>, mut settings: Settings) {
    // Profiles change real settings, not just a label.
    let profile_changed = state.inner.lock().unwrap().settings.profile != settings.profile;
    if profile_changed {
        if let Some((cache_gb, refresh_min, max_file_mb)) = profile_preset(&settings.profile) {
            settings.cache_gb = cache_gb;
            settings.refresh_min = refresh_min;
            settings.max_file_mb = max_file_mb;
        }
    }
    {
        let mut inner = state.inner.lock().unwrap();
        inner.settings = settings.clone();
        log(&mut inner, "Settings save holo.");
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
                    format!("Sotorko: {path} puro drive/system folder mone hocche. Cache slow hote pare, nirdishto game/software folder beche nao."),
                );
            } else {
                log(&mut inner, format!("Folder add holo: {path}"));
            }
        }
        inner.settings.clone()
    };
    save_settings_file(&state, &settings);
    settings
}

#[tauri::command]
fn remove_folder(state: State<AppState>, path: String) -> Settings {
    let settings = {
        let mut inner = state.inner.lock().unwrap();
        inner
            .settings
            .folders
            .retain(|f| !f.eq_ignore_ascii_case(&path));
        log(&mut inner, format!("Folder remove holo: {path}"));
        inner.settings.clone()
    };
    save_settings_file(&state, &settings);
    settings
}

/// Try to raise this process's working-set limits so VirtualLock can pin
/// more pages. Microsoft documents that locking is limited to roughly the
/// minimum working set, and raising the limits needs the
/// SE_INC_BASE_PRIORITY_NAME privilege (administrators / power users).
/// Without it this call simply fails and we fall back gracefully.
#[cfg(windows)]
fn raise_working_set_limit(budget: u64) {
    use windows::Win32::System::Memory::{
        SetProcessWorkingSetSizeEx, QUOTA_LIMITS_HARDWS_MIN_DISABLE,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;
    let min = budget.saturating_add(64 * 1024 * 1024) as usize;
    let max = budget.saturating_add(256 * 1024 * 1024) as usize;
    unsafe {
        let _ = SetProcessWorkingSetSizeEx(
            GetCurrentProcess(),
            min,
            max,
            QUOTA_LIMITS_HARDWS_MIN_DISABLE,
        );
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
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING,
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

/// Lower this thread's I/O priority so loading does not fight the user.
fn set_background_io() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
        };
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
    }
}

fn warm_once(state: &AppState, is_refresh: bool) {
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
    // Never exceed the user budget; always leave safe free RAM for Windows.
    let limit = safe_budget(configured, total_ram, available_ram);
    let config = CacheConfig {
        limit_bytes: limit,
        max_file_bytes: settings.max_file_mb * 1024 * 1024,
        ..CacheConfig::default()
    };

    // Scan without holding the mutex: clone the tracker snapshot first.
    let tracker_snapshot = state.inner.lock().unwrap().tracker.clone();
    let mut candidates = Vec::new();
    for folder in &settings.folders {
        candidates.extend(scan_folder(
            &PathBuf::from(folder),
            &config,
            &tracker_snapshot,
        ));
    }
    let (picked, skipped) = select_with_skipped(candidates, limit);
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
            "Cache korar moto file pawa gelo na, ba RAM budget khub kom. Folder/settings check koro.",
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
        if state.cancel.load(Ordering::Relaxed) {
            break;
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

    let pinned_bytes: u64 = pinned.iter().map(|p| p.size).sum();
    let locked_bytes: u64 = pinned.iter().filter(|p| p.locked).map(|p| p.size).sum();
    let pin_mode = if locked_bytes > 0 && fallback_paths.is_empty() {
        "pinned+locked"
    } else if !pinned.is_empty() {
        "pinned (lock limit reached for some files)"
    } else {
        "standby warming only (pinning unavailable)"
    }
    .to_string();

    {
        let mut inner = state.inner.lock().unwrap();
        inner.status.busy = false;
        inner.status.cached_files = pinned.len()
            + warm_report.as_ref().map(|r| r.files_done).unwrap_or(0);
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
        // NOTE: we deliberately do NOT record our own picks as "usage".
        // Real usage learning comes from ETW (optional) and file access
        // times; recording ourselves would teach the app nothing.
        inner.cached_paths = picked.iter().map(|f| f.path.clone()).collect();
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
                    format!(", {} file budget-e dhoreni", skipped.len())
                }
            ),
        );
    }
    save_tracker(state);
}

#[tauri::command]
fn start_cache(state: State<AppState>) {
    start_cache_inner(&state);
}

fn start_cache_inner(state: &AppState) {
    {
        let mut inner = state.inner.lock().unwrap();
        if inner.settings.folders.is_empty() {
            log(&mut inner, "Age ekta folder add koro.");
            return;
        }
        inner.status.running = true;
        log(&mut inner, "Cache start hocche...");
    }
    state.cancel.store(false, Ordering::Relaxed);
    setup_watcher(state);
    // Exactly one worker thread ever: Stop only flips `running`, and a
    // later Start reuses the same loop instead of spawning a second one.
    if state.worker_running.swap(true, Ordering::SeqCst) {
        return;
    }
    let state_clone = state.clone();
    std::thread::spawn(move || {
        let mut first = true;
        loop {
            let (running, refresh_min) = {
                let inner = state_clone.inner.lock().unwrap();
                (inner.status.running, inner.settings.refresh_min.max(1))
            };
            if running {
                warm_once(&state_clone, !first);
                first = false;
                // Sleep until the next refresh, waking early on Stop.
                for _ in 0..(refresh_min * 60) {
                    if !state_clone.inner.lock().unwrap().status.running {
                        break;
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
            } else {
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    });
}

/// Watch selected folders; when files change, unpin + reload them
/// (a debounced refresh) so updates are never blocked by stale mappings.
fn setup_watcher(state: &AppState) {
    use notify::{RecursiveMode, Watcher};
    let folders = state.inner.lock().unwrap().settings.folders.clone();
    let state_clone = state.clone();
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(event) = res {
            if event.kind.is_modify() || event.kind.is_create() || event.kind.is_remove() {
                let _ = tx.send(());
            }
        }
    });
    if let Ok(mut watcher) = watcher {
        for folder in &folders {
            let _ = watcher.watch(Path::new(folder), RecursiveMode::Recursive);
        }
        *state.watcher.lock().unwrap() = Some(watcher);
        std::thread::spawn(move || {
            while rx.recv().is_ok() {
                // Debounce bursts (game updates touch many files).
                std::thread::sleep(Duration::from_secs(5));
                while rx.try_recv().is_ok() {}
                let running = state_clone.inner.lock().unwrap().status.running;
                if running {
                    {
                        let mut inner = state_clone.inner.lock().unwrap();
                        log(&mut inner, "Folder-e change dhora porlo, cache reload hocche...");
                    }
                    warm_once(&state_clone, true);
                }
            }
        });
    }
}

#[tauri::command]
fn stop_cache(state: State<AppState>) {
    stop_cache_inner(&state);
}

fn stop_cache_inner(state: &AppState) {
    state.cancel.store(true, Ordering::Relaxed);
    let mut inner = state.inner.lock().unwrap();
    inner.status.running = false;
    log(&mut inner, "Cache bondho kora holo.");
}

/// Release every pinned mapping immediately, so games/software can
/// update, truncate or delete their files without interference.
#[tauri::command]
fn release_all(state: State<AppState>) {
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
        "Sob pinned file release kora holo. Ekhon game/software update korte parbe.",
    );
}

#[tauri::command]
fn clear_cache(state: State<AppState>) {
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
        "Cache clear. Windows standby RAM dorkar moto chere dibe.",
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
        let buffer = std::slice::from_raw_parts_mut(
            backing.as_mut_ptr() as *mut u8,
            1024 * 1024,
        );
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
            .ok_or("Age cache start koro, tarpor benchmark.")?
    };
    tauri::async_runtime::spawn_blocking(move || {
        // Disk first (unbuffered, bypasses cache), then RAM (normal read).
        let (bytes, disk) = read_unbuffered(&path).map_err(|e| e.to_string())?;
        let (_, ram) = benchmark_read(&path).map_err(|e| e.to_string())?;
        let mb = bytes as f64 / 1048576.0;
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
struct BoostResult {
    processes_trimmed: usize,
    freed_mb: f64,
    message: String,
}

/// RAM Boost: ask other apps to release RAM they are not actively using
/// (trim their working sets). Windows can page the data back in when an
/// app needs it, so this is a gentle cleanup, not a kill. System and
/// critical processes are always skipped.
fn ram_boost_inner(state: &AppState) -> BoostResult {
    const SKIP: &[&str] = &[
        "system", "registry", "smss.exe", "csrss.exe", "wininit.exe",
        "winlogon.exe", "services.exe", "lsass.exe", "svchost.exe",
        "dwm.exe", "explorer.exe", "fontdrvhost.exe", "sihost.exe",
        "taskhostw.exe", "ctfmon.exe", "conhost.exe", "audiodg.exe",
        "spoolsv.exe", "searchindexer.exe", "msmpeng.exe",
        "securityhealthservice.exe", "wmiprvse.exe", "dllhost.exe",
        "runtimebroker.exe", "shellexperiencehost.exe",
        "startmenuexperiencehost.exe", "textinputhost.exe",
    ];
    let own_pid = std::process::id();
    let mut system = System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    let before: u64 = system.processes().values().map(|p| p.memory()).sum();
    let mut trimmed = 0usize;

    #[cfg(windows)]
    {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
        use windows::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_SET_QUOTA,
        };
        for (pid, process) in system.processes() {
            let pid_u32 = pid.as_u32();
            if pid_u32 <= 4 || pid_u32 == own_pid {
                continue;
            }
            let name = process.name().to_string_lossy().to_lowercase();
            // Never trim games or the foreground app: that causes stutter.
            if SKIP.contains(&name.as_str())
                || GAME_PROCESSES.contains(&name.as_str())
                || pid_u32 == foreground_pid()
                || process.memory() < 20 * 1024 * 1024
            {
                continue;
            }
            unsafe {
                if let Ok(handle) = OpenProcess(
                    PROCESS_SET_QUOTA | PROCESS_QUERY_INFORMATION,
                    false,
                    pid_u32,
                ) {
                    if EmptyWorkingSet(handle).is_ok() {
                        trimmed += 1;
                    }
                    let _ = CloseHandle(handle);
                }
            }
        }
    }

    std::thread::sleep(Duration::from_millis(400));
    system.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    let after: u64 = system.processes().values().map(|p| p.memory()).sum();
    let freed_mb = before.saturating_sub(after) as f64 / 1048576.0;
    let message = format!(
        "RAM Boost: {trimmed} app theke pray {freed_mb:.0} MB RAM mukto holo."
    );
    {
        let mut inner = state.inner.lock().unwrap();
        log(&mut inner, message.clone());
    }
    BoostResult {
        processes_trimmed: trimmed,
        freed_mb,
        message,
    }
}

fn foreground_pid() -> u32 {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetForegroundWindow, GetWindowThreadProcessId,
        };
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        pid
    }
    #[cfg(not(windows))]
    {
        0
    }
}

#[tauri::command]
async fn ram_boost(state: State<'_, AppState>) -> Result<BoostResult, String> {
    let state = state.inner().clone();
    Ok(tauri::async_runtime::spawn_blocking(move || ram_boost_inner(&state))
        .await
        .unwrap_or(BoostResult {
            processes_trimmed: 0,
            freed_mb: 0.0,
            message: "RAM Boost cholte parlo na.".into(),
        }))
}

#[derive(Serialize)]
struct OptimizeResult {
    message: String,
}

fn old_temp_files() -> Vec<(PathBuf, u64)> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) {
        let cutoff = std::time::SystemTime::now() - Duration::from_secs(24 * 3600);
        for entry in entries.flatten() {
            if let Ok(meta) = entry.metadata() {
                if meta.is_file()
                    && meta.modified().map(|t| t < cutoff).unwrap_or(false)
                {
                    out.push((entry.path(), meta.len()));
                }
            }
        }
    }
    out
}

#[tauri::command]
fn temp_cleanup_size() -> f64 {
    old_temp_files().iter().map(|(_, size)| *size).sum::<u64>() as f64 / 1048576.0
}

/// One-click Optimize: RAM Boost + cache refresh + old temp cleanup.
/// Temp files are deleted only when the user confirmed after seeing size.
#[tauri::command]
async fn optimize(
    state: State<'_, AppState>,
    delete_temp: bool,
) -> Result<OptimizeResult, String> {
    let state = state.inner().clone();
    Ok(
        tauri::async_runtime::spawn_blocking(move || optimize_inner(&state, delete_temp))
            .await
            .unwrap_or(OptimizeResult {
                message: "Optimize cholte parlo na.".into(),
            }),
    )
}

fn optimize_inner(state: &AppState, delete_temp: bool) -> OptimizeResult {
    let boost = ram_boost_inner(state);
    let mut cleaned_mb = 0.0f64;
    if delete_temp {
        for (path, size) in old_temp_files() {
            if std::fs::remove_file(&path).is_ok() {
                cleaned_mb += size as f64 / 1048576.0;
            }
        }
    }
    let has_folders = !state.inner.lock().unwrap().settings.folders.is_empty();
    if has_folders {
        start_cache_inner(state);
    }
    let message = format!(
        "Optimize done: {:.0} MB RAM mukto, {:.0} MB temp porishkar{}.",
        boost.freed_mb,
        cleaned_mb,
        if has_folders { ", cache refresh shuru" } else { "" }
    );
    {
        let mut inner = state.inner.lock().unwrap();
        log(&mut inner, message.clone());
    }
    OptimizeResult { message }
}

const GAME_PROCESSES: &[&str] = &[
    "gta5.exe", "rdr2.exe", "valorant.exe", "valorant-win64-shipping.exe",
    "cs2.exe", "csgo.exe", "dota2.exe", "league of legends.exe",
    "fortniteclient-win64-shipping.exe", "pubg.exe", "tslgame.exe",
    "apex legends.exe", "r5apex.exe", "eldenring.exe", "witcher3.exe",
    "cyberpunk2077.exe", "minecraft.exe", "minecraftlauncher.exe", "robloxplayerbeta.exe",
    "fifa23.exe", "fc24.exe", "fc25.exe", "efootball.exe", "genshinimpact.exe",
    "starrail.exe", "wow.exe", "overwatch.exe", "destiny2.exe", "warframe.x64.exe",
];

/// Background monitor: Game Mode detection (cache only, never trim)
/// and memory-pressure protection for pinned files.
fn monitor_loop(state: AppState) {
    let mut game_was_running = false;
    loop {
        std::thread::sleep(Duration::from_secs(15));
        let settings = state.inner.lock().unwrap().settings.clone();

        // Memory pressure: release pins quickly so Windows/other apps
        // are never starved by our cache.
        let (total_ram, available_ram, _) = ram_info();
        let reserve = ((total_ram as f64 * 0.10) as u64).max(512 * 1024 * 1024);
        if available_ram < reserve {
            let mut inner = state.inner.lock().unwrap();
            if !inner.pinned.is_empty() {
                inner.pinned.clear();
                inner.status.pinned_files = 0;
                inner.status.pinned_bytes = 0;
                inner.status.locked_bytes = 0;
                log(
                    &mut inner,
                    "RAM pressure beshi, pinned cache chere deya holo jate onno app slow na hoy.",
                );
            }
        }

        if settings.game_mode {
            let mut system = System::new();
            system.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
            let game = system
                .processes()
                .values()
                .map(|p| p.name().to_string_lossy().to_lowercase())
                .find(|name| GAME_PROCESSES.contains(&name.as_str()));
            match game {
                Some(name) if !game_was_running => {
                    game_was_running = true;
                    {
                        let mut inner = state.inner.lock().unwrap();
                        inner.status.game_detected = name.clone();
                        log(
                            &mut inner,
                            format!("Game Mode: {name} cholche, cache ready kora hocche (trim kora hobe na)."),
                        );
                    }
                    if !settings.folders.is_empty() {
                        start_cache_inner(&state);
                    }
                }
                None if game_was_running => {
                    game_was_running = false;
                    let mut inner = state.inner.lock().unwrap();
                    inner.status.game_detected = String::new();
                    log(&mut inner, "Game bondho, Game Mode off.");
                }
                _ => {}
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
            tracker: UsageTracker::new(),
            pinned: Vec::new(),
        })),
        cancel: Arc::new(AtomicBool::new(false)),
        config_path: Arc::new(Mutex::new(None)),
        worker_running: Arc::new(AtomicBool::new(false)),
        watcher: Arc::new(Mutex::new(None)),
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
            ram_boost,
            optimize,
            temp_cleanup_size
        ])
        .setup(move |app| {
            // Load saved settings.
            if let Ok(dir) = app.path().app_config_dir() {
                let path = dir.join("settings.json");
                *setup_state.config_path.lock().unwrap() = Some(path.clone());
                if let Ok(text) = std::fs::read_to_string(&path) {
                    if let Ok(settings) = serde_json::from_str::<Settings>(&text) {
                        setup_state.inner.lock().unwrap().settings = settings;
                    }
                }
            }
            load_tracker(&setup_state);
            {
                let mut inner = setup_state.inner.lock().unwrap();
                // ETW file-I/O learning needs an elevated ETW session.
                // Until that is enabled and verified, report honestly
                // instead of showing guessed usage numbers.
                inner.status.etw_status = if inner.settings.etw_learning {
                    "not available (ETW needs admin; learning from access times + saved history)"
                        .into()
                } else {
                    "off (learning from access times + saved history)".into()
                };
                inner.status.opened_pinned = None;
                log(&mut inner, "TurboRAM Cache v0.4.0 ready.");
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
            tray
                .tooltip("TurboRAM Cache")
                .on_menu_event(move |app, event| match event.id.as_ref() {
                    "open" => {
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.show();
                            let _ = window.set_focus();
                        }
                    }
                    "start" => start_cache_inner(&tray_state),
                    "stop" => stop_cache_inner(&tray_state),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .build(app)?;

            // Auto-cache on launch when configured.
            let should_auto = {
                let inner = setup_state.inner.lock().unwrap();
                inner.settings.auto_cache && !inner.settings.folders.is_empty()
            };
            if should_auto {
                start_cache_inner(&setup_state);
            }
            // Background monitor: auto boost + game mode.
            let monitor_state = setup_state.clone();
            std::thread::spawn(move || monitor_loop(monitor_state));
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running TurboRAM Cache");
}

