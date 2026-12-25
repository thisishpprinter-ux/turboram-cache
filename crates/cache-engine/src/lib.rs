//! TurboRAM Cache engine.
//!
//! File-level RAM cache: learns which files are used often, selects the
//! most valuable ones that fit the cache budget, and reads them so Windows
//! keeps them in its standby (RAM) cache for fast subsequent opens.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

/// User-tunable cache configuration.
#[derive(Debug, Clone)]
pub struct CacheConfig {
    /// Maximum total bytes to keep warm.
    pub limit_bytes: u64,
    /// Files larger than this are skipped.
    pub max_file_bytes: u64,
    /// Lowercase extensions without dot, e.g. "tmp".
    pub exclude_extensions: Vec<String>,
    /// Lowercase substrings matched against the full path.
    pub exclude_patterns: Vec<String>,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            limit_bytes: 2 * 1024 * 1024 * 1024,
            max_file_bytes: 512 * 1024 * 1024,
            exclude_extensions: vec![
                "tmp".into(),
                "temp".into(),
                "log".into(),
                "part".into(),
                "crdownload".into(),
            ],
            exclude_patterns: vec![
                "\\temp\\".into(),
                "\\cache\\".into(),
                "$recycle.bin".into(),
                "system volume information".into(),
            ],
        }
    }
}

/// A file considered for caching, with its computed value score.
#[derive(Debug, Clone)]
pub struct FileCandidate {
    pub path: PathBuf,
    pub size: u64,
    pub last_access: Option<SystemTime>,
    pub last_write: Option<SystemTime>,
    pub access_count: u32,
    pub score: f64,
}

/// Tracks how often files are used, with time decay, so frequently used
/// files win cache space over merely recent ones.
#[derive(Debug, Default, Clone)]
pub struct UsageTracker {
    entries: HashMap<PathBuf, UsageEntry>,
}

#[derive(Debug, Clone)]
struct UsageEntry {
    count: u32,
    last_seen: SystemTime,
}

impl UsageTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, path: &Path) {
        let entry = self
            .entries
            .entry(path.to_path_buf())
            .or_insert(UsageEntry {
                count: 0,
                last_seen: SystemTime::now(),
            });
        entry.count = entry.count.saturating_add(1);
        entry.last_seen = SystemTime::now();
    }

    pub fn count_for(&self, path: &Path) -> u32 {
        self.entries.get(path).map(|e| e.count).unwrap_or(0)
    }

    /// Drop entries not seen for `max_age`, keeping the tracker small.
    pub fn prune(&mut self, max_age: Duration) {
        let now = SystemTime::now();
        self.entries.retain(|_, e| {
            now.duration_since(e.last_seen)
                .map(|age| age <= max_age)
                .unwrap_or(true)
        });
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

}


/// PIDs that must never be trimmed: visible-window owners plus every
/// descendant process (children, grandchildren, ...), so RAM Boost
/// cannot trim a child process of an app the user can see.
pub fn protected_pids(visible: &HashSet<u32>, parents: &HashMap<u32, u32>) -> HashSet<u32> {
    let mut protected = visible.clone();
    loop {
        let mut grew = false;
        for (pid, parent) in parents {
            if protected.contains(parent) && !protected.contains(pid) {
                protected.insert(*pid);
                grew = true;
            }
        }
        if !grew { break; }
    }
    protected
}

/// Keep only paths that are NOT under `root`. Used when a folder/drive
/// is switched off or removed, including pins made during loading.
pub fn retain_outside_root(paths: Vec<PathBuf>, root: &Path) -> Vec<PathBuf> {
    paths.into_iter().filter(|p| !p.starts_with(root)).collect()
}

/// Score a file's cache value.
///
/// - Frequency matters most (log-scaled so one hot file cannot dominate).
/// - Recency decays with a 7-day half-life.
/// - Large files pay a mild size penalty: caching ten 10 MB files usually
///   beats one 100 MB file.
pub fn score_file(
    access_count: u32,
    last_access: Option<SystemTime>,
    size: u64,
    now: SystemTime,
) -> f64 {
    let frequency = (1.0 + access_count as f64).ln() * 10.0;

    let recency = match last_access {
        Some(t) => {
            let age_days = now
                .duration_since(t)
                .map(|d| d.as_secs_f64() / 86_400.0)
                .unwrap_or(0.0);
            10.0 * 0.5_f64.powf(age_days / 7.0)
        }
        None => 1.0,
    };

    let size_mb = size as f64 / (1024.0 * 1024.0);
    let size_penalty = (1.0 + size_mb).sqrt();

    (frequency + recency) / size_penalty
}

/// True when the file should never be cached under this config.
pub fn is_excluded(path: &Path, size: u64, config: &CacheConfig) -> bool {
    if size == 0 || size > config.max_file_bytes {
        return true;
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        let ext = ext.to_lowercase();
        if config.exclude_extensions.iter().any(|x| *x == ext) {
            return true;
        }
    }
    let full = path.to_string_lossy().to_lowercase().replace('/', "\\");
    config
        .exclude_patterns
        .iter()
        .any(|p| full.contains(&p.to_lowercase()))
}

/// Recursively scan a folder for cacheable files.
pub fn scan_folder(
    root: &Path,
    config: &CacheConfig,
    tracker: &UsageTracker,
) -> Vec<FileCandidate> {
    scan_folder_detailed(root, config, tracker).0
}

/// Like scan_folder, but also lists files that were excluded and why,
/// so nothing disappears silently.
pub fn scan_folder_detailed(
    root: &Path,
    config: &CacheConfig,
    tracker: &UsageTracker,
) -> (Vec<FileCandidate>, Vec<SkippedFile>) {
    let now = SystemTime::now();
    let mut out = Vec::new();
    let mut skipped = Vec::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let meta = match entry.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                let size = meta.len();
                if is_excluded(&path, size, config) {
                    let reason = exclusion_reason(&path, size, config);
                    skipped.push(SkippedFile {
                        path,
                        size,
                        reason,
                    });
                    continue;
                }
                let last_access = meta.accessed().ok();
                let last_write = meta.modified().ok();
                let access_count = tracker.count_for(&path);
                let score = score_file(access_count, last_access.or(last_write), size, now);
                out.push(FileCandidate {
                    path,
                    size,
                    last_access,
                    last_write,
                    access_count,
                    score,
                });
            }
        }
    }
    (out, skipped)
}

/// Pick the highest-value files that fit the cache budget (greedy by score).
pub fn select_files(mut candidates: Vec<FileCandidate>, limit_bytes: u64) -> Vec<FileCandidate> {
    candidates.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut picked = Vec::new();
    let mut total: u64 = 0;
    for candidate in candidates {
        if total + candidate.size <= limit_bytes {
            total += candidate.size;
            picked.push(candidate);
        }
    }
    picked
}

/// Why a file is excluded, in plain English for the Activity page.
pub fn exclusion_reason(path: &Path, size: u64, config: &CacheConfig) -> String {
    if size == 0 {
        return "empty file".into();
    }
    if size > config.max_file_bytes {
        return format!(
            "too large (over {} MB limit)",
            config.max_file_bytes / (1024 * 1024)
        );
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        if config
            .exclude_extensions
            .iter()
            .any(|x| *x == ext.to_lowercase())
        {
            return format!("excluded file type (.{})", ext.to_lowercase());
        }
    }
    "excluded folder (cache/temp/system)".into()
}

/// Generation counter for cache work. Every stop/release/remove bumps
/// the generation; a loading pass may only store its pins if the
/// generation is still the one it started with.
#[derive(Debug, Default)]
pub struct Generation {
    current: std::sync::atomic::AtomicU64,
}

impl Generation {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn current(&self) -> u64 {
        self.current.load(std::sync::atomic::Ordering::SeqCst)
    }
    pub fn bump(&self) -> u64 {
        self.current
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1
    }
    pub fn is_current(&self, generation: u64) -> bool {
        self.current() == generation
    }
}

/// Available RAM corrected for our own pins.
pub fn effective_available(available_ram: u64, own_pinned_bytes: u64) -> u64 {
    available_ram.saturating_add(own_pinned_bytes)
}

/// After memory pressure releases the cache, wait before pinning again.
pub fn pressure_cooldown_elapsed(released_at: Option<Instant>, now: Instant) -> bool {
    match released_at {
        None => true,
        Some(t) => now.duration_since(t) >= Duration::from_secs(300),
    }
}

/// A file that did not fit the budget, with the reason shown to the user.
#[derive(Debug, Clone)]
pub struct SkippedFile {
    pub path: PathBuf,
    pub size: u64,
    pub reason: String,
}

/// Like select_files, but also returns what was skipped and why.
/// If everything fits, everything is picked and skipped is empty.
pub fn select_with_skipped(
    mut candidates: Vec<FileCandidate>,
    limit_bytes: u64,
) -> (Vec<FileCandidate>, Vec<SkippedFile>) {
    candidates.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut picked = Vec::new();
    let mut skipped = Vec::new();
    let mut total: u64 = 0;
    for candidate in candidates {
        if total + candidate.size <= limit_bytes {
            total += candidate.size;
            picked.push(candidate);
        } else {
            skipped.push(SkippedFile {
                path: candidate.path,
                size: candidate.size,
                reason: "budget full (lower priority)".into(),
            });
        }
    }
    (picked, skipped)
}

/// Safe cache budget: never exceed the user's budget, always leave at
/// least max(1 GiB, 15% of total RAM) available for Windows and other apps,
/// and never take more than half of total RAM.
pub fn safe_budget(configured: u64, total_ram: u64, available_ram: u64) -> u64 {
    let reserve = (total_ram as f64 * 0.15) as u64;
    let reserve = reserve.max(1024 * 1024 * 1024);
    let by_available = available_ram.saturating_sub(reserve);
    configured.min(by_available).min(total_ram / 2)
}

/// Real profile presets: (cache_gb, refresh_min, max_file_mb).
pub fn profile_preset(profile: &str) -> Option<(f64, u64, u64)> {
    match profile {
        "game" => Some((4.0, 5, 1024)),
        "study" => Some((1.0, 15, 256)),
        "office" => Some((2.0, 10, 512)),
        "balanced" => Some((2.0, 10, 512)),
        _ => None,
    }
}

/// True for a whole drive root or a Windows system folder, where caching
/// everything would be wasteful or harmful. The UI warns before adding.
pub fn is_dangerous_folder(path: &Path) -> bool {
    let text = path
        .to_string_lossy()
        .to_lowercase()
        .replace('/', "\\");
    let trimmed = text.trim_end_matches('\\');
    // Drive root like "c:" or "c:\\"
    if trimmed.len() == 2 && trimmed.ends_with(':') {
        return true;
    }
    const SYSTEM: &[&str] = &[
        "\\windows",
        "\\program files",
        "\\program files (x86)",
        "\\programdata",
        "\\system volume information",
        "\\$recycle.bin",
    ];
    SYSTEM.iter().any(|s| trimmed.ends_with(s) || trimmed.contains(&format!("{s}\\")))
}

/// Shrink the configured cache when RAM is under pressure so other apps
/// are not starved. Never exceeds 60% of free RAM or 50% of total RAM,
/// and keeps a 256 MB floor when that much is safely available.
pub fn adaptive_limit(configured: u64, total_ram: u64, free_ram: u64) -> u64 {
    let by_free = (free_ram as f64 * 0.6) as u64;
    let by_total = total_ram / 2;
    let cap = by_free.min(by_total);
    let floor = 256 * 1024 * 1024;
    if cap < floor {
        return cap.min(configured);
    }
    configured.min(cap).max(floor.min(configured))
}

/// Result of a warming pass.
#[derive(Debug, Clone, Default)]
pub struct WarmReport {
    pub files_done: usize,
    pub files_failed: usize,
    pub bytes_read: u64,
    pub elapsed: Duration,
}

impl WarmReport {
    pub fn mb_per_sec(&self) -> f64 {
        let secs = self.elapsed.as_secs_f64().max(0.001);
        self.bytes_read as f64 / (1024.0 * 1024.0) / secs
    }
}

/// Read files sequentially so the OS keeps them in its RAM cache.
/// `progress(done, total)` is called after each file. Set `cancel` to stop.
pub fn warm_files(
    paths: &[PathBuf],
    cancel: &AtomicBool,
    mut progress: impl FnMut(usize, usize),
) -> WarmReport {
    let start = Instant::now();
    let mut report = WarmReport::default();
    let mut buffer = vec![0u8; 1024 * 1024];

    for (i, path) in paths.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        match read_fully(path, &mut buffer, cancel) {
            Ok(bytes) => {
                report.files_done += 1;
                report.bytes_read += bytes;
            }
            Err(_) => {
                report.files_failed += 1;
            }
        }
        progress(i + 1, paths.len());
    }
    report.elapsed = start.elapsed();
    report
}

fn read_fully(path: &Path, buffer: &mut [u8], cancel: &AtomicBool) -> io::Result<u64> {
    let mut file = File::open(path)?;
    let mut total: u64 = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let read = file.read(buffer)?;
        if read == 0 {
            break;
        }
        total += read as u64;
    }
    Ok(total)
}

/// Time a full read of one file. Used for before/after benchmarks:
/// first read comes from disk, a warm read comes from RAM.
pub fn benchmark_read(path: &Path) -> io::Result<(u64, Duration)> {
    let cancel = AtomicBool::new(false);
    let mut buffer = vec![0u8; 1024 * 1024];
    let start = Instant::now();
    let bytes = read_fully(path, &mut buffer, &cancel)?;
    Ok((bytes, start.elapsed()))
}


// ---------- v0.7 Smart Drive engine ----------

/// One learned usage record, persisted by the app as JSON.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageRecord {
    pub path: PathBuf,
    pub opens: u32,
    pub last_seen_unix: u64,
}

/// Forget files not opened for `max_age_days` (default use: 90).
pub fn prune_usage(records: Vec<UsageRecord>, now_unix: u64, max_age_days: u64) -> Vec<UsageRecord> {
    let cutoff = now_unix.saturating_sub(max_age_days * 86_400);
    records.into_iter().filter(|r| r.last_seen_unix >= cutoff).collect()
}

/// Smart score: frequency + recency (14-day half-life) divided by a size
/// penalty. Small files benefit more on an HDD (seek time dominates), so
/// on HDD the size penalty is stronger; on SSD everything scores lower
/// because caching helps less.
pub fn smart_score(opens: u32, last_seen_unix: Option<u64>, size: u64, now_unix: u64, is_hdd: bool) -> f64 {
    let frequency = (1.0 + opens as f64).ln() * 12.0;
    let recency = match last_seen_unix {
        Some(t) => {
            let age_days = now_unix.saturating_sub(t) as f64 / 86_400.0;
            12.0 * 0.5_f64.powf(age_days / 14.0)
        }
        None => 0.5,
    };
    let size_mb = size as f64 / (1024.0 * 1024.0);
    let penalty = if is_hdd {
        (1.0 + size_mb).powf(0.65)
    } else {
        (1.0 + size_mb).sqrt()
    };
    let drive_factor = if is_hdd { 1.0 } else { 0.35 };
    (frequency + recency) / penalty * drive_factor
}

/// Always-keep / never-cache rules. An entry is either an extension
/// (".mkv" or "*.mkv") or a file/folder path prefix.
#[derive(Debug, Clone, Default)]
pub struct RuleSet {
    pub always_keep: Vec<String>,
    pub never_cache: Vec<String>,
}

fn rule_matches(entry: &str, path: &Path) -> bool {
    let e = entry.trim().to_lowercase();
    if e.is_empty() { return false; }
    if let Some(ext) = e.strip_prefix("*.").or_else(|| e.strip_prefix('.')) {
        if !ext.contains(['\\', '/']) {
            return path.extension().and_then(|x| x.to_str())
                .map(|x| x.to_lowercase() == ext).unwrap_or(false);
        }
    }
    let full = path.to_string_lossy().to_lowercase().replace('/', "\\");
    let prefix = e.replace('/', "\\");
    let prefix = prefix.trim_end_matches('\\');
    full == prefix || full.starts_with(&format!("{prefix}\\"))
}

impl RuleSet {
    pub fn is_always_keep(&self, path: &Path) -> bool {
        self.always_keep.iter().any(|e| rule_matches(e, path))
    }
    pub fn is_never_cache(&self, path: &Path) -> bool {
        // Never-cache wins over always-keep: safety first.
        self.never_cache.iter().any(|e| rule_matches(e, path))
    }
}

/// Suggested cache size: 25% of total RAM, at least 1 GB, at most half.
pub fn suggested_cache_bytes(total_ram: u64) -> u64 {
    let gb = 1024 * 1024 * 1024;
    (total_ram / 4).clamp(gb.min(total_ram / 2), total_ram / 2)
}

/// Protected system locations that Smart Drive never indexes/caches.
pub fn is_protected_path(path: &Path) -> bool {
    let full = path.to_string_lossy().to_lowercase().replace('/', "\\");
    const PROTECTED: &[&str] = &[
        "\\windows\\", "\\program files\\", "\\program files (x86)\\",
        "\\programdata\\", "\\system volume information", "\\$recycle.bin",
        "\\recovery\\", "pagefile.sys", "hiberfil.sys", "swapfile.sys",
        "\\appdata\\local\\temp\\",
    ];
    PROTECTED.iter().any(|p| full.contains(p))
        || full.ends_with("\\windows")
        || full.ends_with("\\program files")
        || full.ends_with("\\program files (x86)")
}

/// Background index: walk names + sizes only (metadata), never read file
/// contents. Cancellable, capped, skips protected/excluded locations.
/// `progress(indexed_count)` is called periodically.
pub fn index_folder(
    root: &Path,
    config: &CacheConfig,
    rules: &RuleSet,
    cancel: &AtomicBool,
    max_files: usize,
    mut progress: impl FnMut(usize),
) -> Vec<FileCandidate> {
    let now = SystemTime::now();
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) || out.len() >= max_files {
            break;
        }
        if is_protected_path(&dir) && dir != root {
            continue;
        }
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            if out.len() >= max_files { break; }
            let path = entry.path();
            let meta = match entry.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            if meta.is_dir() {
                if !is_protected_path(&path) {
                    stack.push(path);
                }
            } else if meta.is_file() {
                let size = meta.len();
                if rules.is_never_cache(&path) || is_protected_path(&path) {
                    continue;
                }
                if is_excluded(&path, size, config) && !rules.is_always_keep(&path) {
                    continue;
                }
                if size == 0 { continue; }
                let last_write = meta.modified().ok();
                out.push(FileCandidate {
                    path,
                    size,
                    last_access: meta.accessed().ok(),
                    last_write,
                    access_count: 0,
                    score: score_file(0, last_write, size, now),
                });
                if out.len() % 2000 == 0 {
                    progress(out.len());
                }
            }
        }
    }
    progress(out.len());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(name: &str, size: u64, score: f64) -> FileCandidate {
        FileCandidate {
            path: PathBuf::from(name),
            size,
            last_access: None,
            last_write: None,
            access_count: 0,
            score,
        }
    }

    #[test]
    fn frequent_files_score_higher() {
        let now = SystemTime::now();
        let hot = score_file(50, Some(now), 10 * 1024 * 1024, now);
        let cold = score_file(0, Some(now), 10 * 1024 * 1024, now);
        assert!(hot > cold);
    }

    #[test]
    fn recency_decays() {
        let now = SystemTime::now();
        let week_ago = now - Duration::from_secs(7 * 86_400);
        let fresh = score_file(1, Some(now), 1024 * 1024, now);
        let old = score_file(1, Some(week_ago), 1024 * 1024, now);
        assert!(fresh > old);
    }

    #[test]
    fn selection_respects_budget_and_score() {
        let files = vec![
            candidate("a.bin", 600, 1.0),
            candidate("b.bin", 500, 9.0),
            candidate("c.bin", 500, 8.0),
            candidate("d.bin", 100, 0.5),
        ];
        let picked = select_files(files, 1000);
        let names: Vec<_> = picked
            .iter()
            .map(|f| f.path.to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["b.bin".to_string(), "c.bin".to_string()]);
    }

    #[test]
    fn exclusions_work() {
        let config = CacheConfig::default();
        assert!(is_excluded(Path::new("C:\\games\\save.tmp"), 100, &config));
        assert!(is_excluded(
            Path::new("C:\\games\\huge.bin"),
            config.max_file_bytes + 1,
            &config
        ));
        assert!(is_excluded(
            Path::new("C:\\$Recycle.Bin\\x.bin"),
            100,
            &config
        ));
        assert!(!is_excluded(
            Path::new("C:\\games\\level1.dat"),
            100,
            &config
        ));
    }

    #[test]
    fn adaptive_limit_shrinks_under_pressure() {
        let gb = 1024 * 1024 * 1024;
        // Plenty free: configured limit stands.
        assert_eq!(adaptive_limit(2 * gb, 16 * gb, 10 * gb), 2 * gb);
        // Little free: capped at 60% of free.
        let capped = adaptive_limit(4 * gb, 8 * gb, gb);
        assert!(capped <= (gb as f64 * 0.6) as u64);
        // Never more than half of total RAM.
        assert!(adaptive_limit(32 * gb, 8 * gb, 8 * gb) <= 4 * gb);
    }

    #[test]
    fn tracker_counts_and_prunes() {
        let mut tracker = UsageTracker::new();
        tracker.record(Path::new("a.bin"));
        tracker.record(Path::new("a.bin"));
        assert_eq!(tracker.count_for(Path::new("a.bin")), 2);
        tracker.prune(Duration::from_secs(3600));
        assert_eq!(tracker.len(), 1);
    }

    #[test]
    fn warm_and_benchmark_real_file() {
        let dir = std::env::temp_dir().join("turboram-engine-test");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("data.bin");
        std::fs::write(&file, vec![7u8; 3 * 1024 * 1024]).unwrap();

        let cancel = AtomicBool::new(false);
        let mut calls = 0;
        let report = warm_files(&[file.clone()], &cancel, |_, _| calls += 1);
        assert_eq!(report.files_done, 1);
        assert_eq!(report.bytes_read, 3 * 1024 * 1024);
        assert_eq!(calls, 1);
        assert!(report.mb_per_sec() > 0.0);

        let (bytes, _) = benchmark_read(&file).unwrap();
        assert_eq!(bytes, 3 * 1024 * 1024);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn skipped_files_have_reasons() {
        let files = vec![candidate("a.bin", 800, 9.0), candidate("b.bin", 800, 1.0)];
        let (picked, skipped) = select_with_skipped(files, 1000);
        assert_eq!(picked.len(), 1);
        assert_eq!(skipped.len(), 1);
        assert!(!skipped[0].reason.is_empty());
        // Everything fits: nothing skipped.
        let files = vec![candidate("a.bin", 100, 1.0)];
        let (picked, skipped) = select_with_skipped(files, 1000);
        assert_eq!(picked.len(), 1);
        assert!(skipped.is_empty());
    }

    #[test]
    fn safe_budget_leaves_reserve() {
        let gb = 1024 * 1024 * 1024;
        // 8 GB total, 3 GB available: reserve is max(1GB, 15%)=1.2GB.
        let budget = safe_budget(4 * gb, 8 * gb, 3 * gb);
        assert!(budget <= 3 * gb - gb);
        // Almost no RAM available: budget collapses to zero, never negative.
        assert_eq!(safe_budget(4 * gb, 8 * gb, gb / 2), 0);
        // User budget is never exceeded.
        assert!(safe_budget(gb, 32 * gb, 30 * gb) <= gb);
    }

    #[test]
    fn profiles_and_dangerous_folders() {
        assert_eq!(profile_preset("game"), Some((4.0, 5, 1024)));
        assert!(profile_preset("nope").is_none());
        assert!(is_dangerous_folder(Path::new("C:\\")));
        assert!(is_dangerous_folder(Path::new("C:\\Windows")));
        assert!(is_dangerous_folder(Path::new("D:\\Program Files\\Steam")));
        assert!(!is_dangerous_folder(Path::new("D:\\Games\\GTA V")));
    }

    #[test]
    fn release_during_load_cannot_restore_pins() {
        let generation = Generation::new();
        let started = generation.current();
        // User presses Release all while loading.
        generation.bump();
        assert!(!generation.is_current(started));
        // A fresh pass uses the new generation and may store pins.
        assert!(generation.is_current(generation.current()));
    }

    #[test]
    fn budget_counts_own_pins() {
        let gb = 1024 * 1024 * 1024;
        // 8 GB total, 2 GB available, but 2 GB of that is our own pins
        // already counted out of available: budget must not shrink.
        let available = effective_available(2 * gb, 2 * gb);
        assert_eq!(available, 4 * gb);
        let budget = safe_budget(2 * gb, 8 * gb, available);
        assert_eq!(budget, 2 * gb);
    }

    #[test]
    fn pressure_cooldown_waits() {
        let now = Instant::now();
        assert!(pressure_cooldown_elapsed(None, now));
        assert!(!pressure_cooldown_elapsed(Some(now), now));
        assert!(pressure_cooldown_elapsed(
            Some(now - Duration::from_secs(301)),
            now
        ));
    }

    #[test]
    fn excluded_files_are_listed_with_reason() {
        let dir = std::env::temp_dir().join("turboram-excluded-test");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("big.bin"), vec![1u8; 2048]).unwrap();
        std::fs::write(dir.join("skip.tmp"), vec![1u8; 10]).unwrap();
        std::fs::write(dir.join("ok.dat"), vec![1u8; 10]).unwrap();
        let mut config = CacheConfig::default();
        config.exclude_patterns.clear();
        config.max_file_bytes = 1024;
        let (found, skipped) =
            scan_folder_detailed(&dir, &config, &UsageTracker::new());
        assert_eq!(found.len(), 1);
        assert_eq!(skipped.len(), 2);
        assert!(skipped.iter().any(|f| f.reason.contains("too large")));
        assert!(skipped.iter().any(|f| f.reason.contains("excluded")));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn boost_protects_whole_process_tree() {
        let visible: HashSet<u32> = [100].into_iter().collect();
        let parents: HashMap<u32, u32> =
            [(101, 100), (102, 101), (200, 1)].into_iter().collect();
        let protected = protected_pids(&visible, &parents);
        assert!(protected.contains(&100));
        assert!(protected.contains(&101)); // child of visible app
        assert!(protected.contains(&102)); // grandchild
        assert!(!protected.contains(&200));
    }

    #[test]
    fn folder_off_drops_its_paths_only() {
        let paths = vec![
            PathBuf::from("H:/Games/a.bin"),
            PathBuf::from("H:/Docs/b.bin"),
        ];
        let kept = retain_outside_root(paths, Path::new("H:/Games"));
        assert_eq!(kept, vec![PathBuf::from("H:/Docs/b.bin")]);
    }

    #[test]
    fn smart_score_prefers_used_small_hdd_files() {
        let now = 1_800_000_000u64;
        let hot_small = smart_score(30, Some(now), 2 * 1024 * 1024, now, true);
        let cold_big = smart_score(0, None, 400 * 1024 * 1024, now, true);
        assert!(hot_small > cold_big);
        // Same file scores lower on SSD (less benefit).
        let on_ssd = smart_score(30, Some(now), 2 * 1024 * 1024, now, false);
        assert!(hot_small > on_ssd);
        // Recency decays.
        let old = smart_score(30, Some(now - 60 * 86_400), 2 * 1024 * 1024, now, true);
        assert!(hot_small > old);
    }

    #[test]
    fn usage_prune_forgets_old_files() {
        let now = 1_800_000_000u64;
        let records = vec![
            UsageRecord { path: "a".into(), opens: 3, last_seen_unix: now },
            UsageRecord { path: "b".into(), opens: 3, last_seen_unix: now - 100 * 86_400 },
        ];
        let kept = prune_usage(records, now, 90);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].path, PathBuf::from("a"));
    }

    #[test]
    fn always_never_rules_match() {
        let rules = RuleSet {
            always_keep: vec!["H:\\Docs".into(), ".pdf".into()],
            never_cache: vec!["*.mkv".into(), "H:\\Docs\\secret".into()],
        };
        assert!(rules.is_always_keep(Path::new("H:\\Docs\\a.txt")));
        assert!(rules.is_always_keep(Path::new("H:\\x\\b.PDF")));
        assert!(rules.is_never_cache(Path::new("H:\\Movies\\c.mkv")));
        assert!(rules.is_never_cache(Path::new("H:\\Docs\\secret\\d.txt")));
        assert!(!rules.is_never_cache(Path::new("H:\\Docs\\a.txt")));
    }

    #[test]
    fn suggested_cache_is_sane() {
        let gb = 1024 * 1024 * 1024;
        assert_eq!(suggested_cache_bytes(16 * gb), 4 * gb);
        assert!(suggested_cache_bytes(4 * gb) <= 2 * gb);
        assert!(suggested_cache_bytes(64 * gb) <= 32 * gb);
    }

    #[test]
    fn protected_paths_are_skipped() {
        assert!(is_protected_path(Path::new("C:\\Windows\\System32\\x.dll")));
        assert!(is_protected_path(Path::new("H:\\$Recycle.Bin\\x")));
        assert!(is_protected_path(Path::new("C:\\pagefile.sys")));
        assert!(!is_protected_path(Path::new("H:\\Docs\\report.pdf")));
    }

    #[test]
    fn index_respects_cap_and_rules() {
        // Not temp_dir(): on Windows that is AppData\\Local\\Temp,
        // which is a protected path and would be skipped entirely.
        let dir = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("turboram-index-test");
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..5 {
            std::fs::write(dir.join(format!("f{i}.dat")), vec![1u8; 10]).unwrap();
        }
        std::fs::write(dir.join("skip.mkv"), vec![1u8; 10]).unwrap();
        let mut config = CacheConfig::default();
        config.exclude_patterns.clear();
        let rules = RuleSet { always_keep: vec![], never_cache: vec!["*.mkv".into()] };
        let cancel = AtomicBool::new(false);
        let found = index_folder(&dir, &config, &rules, &cancel, 3, |_| {});
        assert_eq!(found.len(), 3); // cap
        let found = index_folder(&dir, &config, &rules, &cancel, 100, |_| {});
        assert_eq!(found.len(), 5); // mkv excluded by rule
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn scan_finds_cacheable_files() {
        let dir = std::env::temp_dir().join("turboram-scan-test");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.dat"), vec![1u8; 100]).unwrap();
        std::fs::write(dir.join("sub").join("b.dat"), vec![1u8; 100]).unwrap();
        std::fs::write(dir.join("skip.tmp"), vec![1u8; 100]).unwrap();

        // The test dir lives under the OS temp folder, which the default
        // exclude patterns would skip on Windows; clear them for this test.
        let mut config = CacheConfig::default();
        config.exclude_patterns.clear();
        let found = scan_folder(&dir, &config, &UsageTracker::new());
        assert_eq!(found.len(), 2);
        std::fs::remove_dir_all(&dir).ok();
    }
}
