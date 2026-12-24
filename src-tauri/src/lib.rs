use cache_engine::{
    adaptive_limit, benchmark_read, scan_folder, select_files, warm_files, CacheConfig,
    UsageTracker,
};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::PathBuf;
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
    pub auto_boost: bool,
    pub auto_boost_threshold: u64,
    pub boost_interval_min: u64,
    pub game_mode: bool,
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
            auto_boost: false,
            auto_boost_threshold: 85,
            boost_interval_min: 0,
            game_mode: false,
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
    pub game_detected: String,
    pub log: Vec<String>,
}

struct Inner {
    settings: Settings,
    status: Status,
    cached_paths: Vec<PathBuf>,
    tracker: UsageTracker,
}

#[derive(Clone)]
struct AppState {
    inner: Arc<Mutex<Inner>>,
    cancel: Arc<AtomicBool>,
    config_path: Arc<Mutex<Option<PathBuf>>>,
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

/// Approximate Windows standby/cached RAM: available minus truly free.
fn cached_ram_info() -> u64 {
    let mut system = System::new();
    system.refresh_memory();
    system
        .available_memory()
        .saturating_sub(system.free_memory())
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
fn save_settings(state: State<AppState>, settings: Settings) {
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
            log(&mut inner, format!("Folder add holo: {path}"));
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

fn warm_once(state: &AppState, is_refresh: bool) {
    let settings = {
        let mut inner = state.inner.lock().unwrap();
        if inner.status.busy {
            return;
        }
        inner.status.busy = true;
        inner.settings.clone()
    };

    let (total_ram, free_ram, _) = ram_info();
    let configured = (settings.cache_gb * 1024.0 * 1024.0 * 1024.0) as u64;
    let limit = adaptive_limit(configured, total_ram, free_ram);
    let config = CacheConfig {
        limit_bytes: limit,
        max_file_bytes: settings.max_file_mb * 1024 * 1024,
        ..CacheConfig::default()
    };

    let mut candidates = Vec::new();
    {
        let inner = state.inner.lock().unwrap();
        for folder in &settings.folders {
            candidates.extend(scan_folder(&PathBuf::from(folder), &config, &inner.tracker));
        }
    }
    let picked = select_files(candidates, limit);
    let paths: Vec<PathBuf> = picked.iter().map(|f| f.path.clone()).collect();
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

    if paths.is_empty() {
        let mut inner = state.inner.lock().unwrap();
        inner.status.busy = false;
        log(
            &mut inner,
            "Cache korar moto file pawa gelo na. Folder check koro.",
        );
        return;
    }

    let report = warm_files(&paths, &state.cancel, |_, _| {});

    let mut inner = state.inner.lock().unwrap();
    inner.status.busy = false;
    inner.status.cached_files = report.files_done;
    inner.status.cached_bytes = picked_bytes;
    inner.status.last_mb_per_sec = report.mb_per_sec();
    inner.status.top_files = top_files;
    if is_refresh {
        inner.status.refresh_count += 1;
    }
    for path in &paths {
        inner.tracker.record(path);
    }
    inner.cached_paths = paths;
    log(
        &mut inner,
        format!(
            "{}: {} file, {:.0} MB RAM-e warm ({:.0} MB/s){}",
            if is_refresh { "Refresh" } else { "Cache ready" },
            report.files_done,
            report.bytes_read as f64 / 1048576.0,
            report.mb_per_sec(),
            if report.files_failed > 0 {
                format!(", {} ta pora jayni", report.files_failed)
            } else {
                String::new()
            }
        ),
    );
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
        if inner.status.running {
            return;
        }
        inner.status.running = true;
        log(&mut inner, "Cache start hocche...");
    }
    state.cancel.store(false, Ordering::Relaxed);
    let state_clone = state.clone();
    std::thread::spawn(move || {
        warm_once(&state_clone, false);
        loop {
            let (running, refresh_min) = {
                let inner = state_clone.inner.lock().unwrap();
                (inner.status.running, inner.settings.refresh_min.max(1))
            };
            if !running {
                break;
            }
            // Sleep in small steps so Stop reacts quickly.
            for _ in 0..(refresh_min * 60) {
                if !state_clone.inner.lock().unwrap().status.running {
                    return;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
            if state_clone.inner.lock().unwrap().status.running {
                warm_once(&state_clone, true);
            }
        }
    });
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

#[tauri::command]
fn clear_cache(state: State<AppState>) {
    state.cancel.store(true, Ordering::Relaxed);
    let mut inner = state.inner.lock().unwrap();
    inner.status.running = false;
    inner.status.cached_files = 0;
    inner.status.cached_bytes = 0;
    inner.status.refresh_count = 0;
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

#[tauri::command]
fn benchmark(state: State<AppState>) -> Result<BenchmarkResult, String> {
    let path = {
        let inner = state.inner.lock().unwrap();
        inner
            .cached_paths
            .iter()
            .max_by_key(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
            .cloned()
            .ok_or("Age cache start koro, tarpor benchmark.")?
    };
    let (bytes, first) = benchmark_read(&path).map_err(|e| e.to_string())?;
    let (_, warm) = benchmark_read(&path).map_err(|e| e.to_string())?;
    let mb = bytes as f64 / 1048576.0;
    Ok(BenchmarkResult {
        file: path.to_string_lossy().to_string(),
        size_mb: mb,
        first_mb_per_sec: mb / first.as_secs_f64().max(0.001),
        warm_mb_per_sec: mb / warm.as_secs_f64().max(0.001),
    })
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
            if SKIP.contains(&name.as_str()) || process.memory() < 20 * 1024 * 1024 {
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

#[tauri::command]
fn ram_boost(state: State<AppState>) -> BoostResult {
    ram_boost_inner(&state)
}

#[derive(Serialize)]
struct OptimizeResult {
    message: String,
}

/// One-click Optimize: RAM Boost + cache refresh + old temp files cleanup.
#[tauri::command]
fn optimize(state: State<AppState>) -> OptimizeResult {
    let boost = ram_boost_inner(&state);
    // Clean temp files older than a day (best effort, locked files skipped).
    let mut cleaned_mb = 0.0f64;
    if let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) {
        let cutoff = std::time::SystemTime::now() - Duration::from_secs(24 * 3600);
        for entry in entries.flatten() {
            if let Ok(meta) = entry.metadata() {
                if meta.is_file()
                    && meta.modified().map(|t| t < cutoff).unwrap_or(false)
                    && std::fs::remove_file(entry.path()).is_ok()
                {
                    cleaned_mb += meta.len() as f64 / 1048576.0;
                }
            }
        }
    }
    let has_folders = !state.inner.lock().unwrap().settings.folders.is_empty();
    if has_folders {
        start_cache_inner(&state);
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

#[derive(Serialize)]
struct UpdateInfo {
    current: String,
    message: String,
}

#[tauri::command]
fn check_update() -> UpdateInfo {
    // The GitHub repo is private, so an unauthenticated update check cannot
    // read it. Report the current version honestly instead of faking one.
    UpdateInfo {
        current: env!("CARGO_PKG_VERSION").to_string(),
        message: format!(
            "Current version v{}. Repo private bole auto update check ekhono chalu na — notun version Muse baniye debe.",
            env!("CARGO_PKG_VERSION")
        ),
    }
}

const GAME_PROCESSES: &[&str] = &[
    "gta5.exe", "rdr2.exe", "valorant.exe", "valorant-win64-shipping.exe",
    "cs2.exe", "csgo.exe", "dota2.exe", "league of legends.exe",
    "fortniteclient-win64-shipping.exe", "pubg.exe", "tslgame.exe",
    "apex legends.exe", "r5apex.exe", "eldenring.exe", "witcher3.exe",
    "cyberpunk2077.exe", "minecraft.exe", "javaw.exe", "robloxplayerbeta.exe",
    "fifa23.exe", "fc24.exe", "fc25.exe", "efootball.exe", "genshinimpact.exe",
    "starrail.exe", "wow.exe", "overwatch.exe", "destiny2.exe", "warframe.x64.exe",
];

/// Background monitor: auto RAM Boost (threshold / interval) + Game Mode.
fn monitor_loop(state: AppState) {
    let mut last_boost = std::time::Instant::now() - Duration::from_secs(3600);
    let mut game_was_running = false;
    loop {
        std::thread::sleep(Duration::from_secs(30));
        let settings = state.inner.lock().unwrap().settings.clone();
        let (total, _free, used) = ram_info();
        let used_pct = if total > 0 { used * 100 / total } else { 0 };
        let since_boost = last_boost.elapsed().as_secs();

        if settings.auto_boost
            && used_pct >= settings.auto_boost_threshold
            && since_boost >= 600
        {
            ram_boost_inner(&state);
            last_boost = std::time::Instant::now();
            continue;
        }
        if settings.boost_interval_min > 0
            && since_boost >= settings.boost_interval_min * 60
        {
            ram_boost_inner(&state);
            last_boost = std::time::Instant::now();
            continue;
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
                        log(&mut inner, format!("Game Mode: {name} cholche, boost + cache!"));
                    }
                    ram_boost_inner(&state);
                    last_boost = std::time::Instant::now();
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
        })),
        cancel: Arc::new(AtomicBool::new(false)),
        config_path: Arc::new(Mutex::new(None)),
    };
    let setup_state = state.clone();

    tauri::Builder::default()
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
            benchmark,
            ram_boost,
            optimize,
            check_update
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
            {
                let mut inner = setup_state.inner.lock().unwrap();
                log(&mut inner, "TurboRAM Cache ready.");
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

// Keep VecDeque import used for future log trimming changes.
#[allow(dead_code)]
fn _unused(_: VecDeque<String>) {}
