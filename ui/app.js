const invoke = window.__TAURI__.core.invoke;
const $ = (id) => document.getElementById(id);
const ramHistory = [];
let settings = null;
const APP_VERSION = "0.4.0";

const fmtGB = (bytes) => (bytes / 1073741824).toFixed(1) + " GB";
const fmtMB = (bytes) => Math.round(bytes / 1048576) + " MB";

const I18N = {
  bn: {
    tagline: "Extra RAM diye HDD fast koro", pinned: "RAM-e pinned",
    cachedRamNote: "Standby cache (Task Manager-e In use-e dekha jay na)",
    refresh: "Refresh", measure: "Goti mapo", benchNote: "Disk (unbuffered) → RAM",
    folders: "Cache folder", addFolder: "➕ Folder Add",
    noFolder: "Ekono folder add koroni. HDD-r game / software / project folder add koro.",
    settings: "Settings", profile: "Profile", cacheSize: "Cache size",
    maxFile: "Max file (MB)", refreshMin: "Refresh (minute)",
    autoCache: "App khulle auto-cache", autostart: "Windows-er sathe start",
    gameMode: "Game Mode (game cholle auto cache, trim na)",
    etw: "ETW usage learning (admin lage)",
    start: "▶ Start Cache", stop: "⏹ Stop", releaseAll: "Release all",
    updateCheck: "Update check", topFiles: "RAM-e thaka top file",
    noTopFiles: "Cache start korle ekhane file list dekhabe. Folder drag kore app-e chere dileo add hobe.",
    skipped: "Budget-e dhoreni (skipped)", noSkipped: "Kichu skipped hoy ni.",
    note: "Note: Eta file-level RAM cache, PrimoCache-er moto driver-level block cache na. Pinned file update korte chaile age Release all chap dao.",
    running: "● Cholche", busy: "● Cache hocche...", off: "● Bondho",
    times: "bar", remove: "Remove",
    boostWarn: "RAM Boost onno app-er RAM chere dite bolbe. Game ar samner app bad deya hobe, tobuo kichu app ektu slow hote pare. Chalabe?",
    dangerWarn: "Eta puro drive ba system folder mone hocche. Cache khub slow hobe ebong onek RAM lagte pare. Tobuo add korbe?",
    tempAsk: (mb) => `Optimize: RAM Boost + cache refresh hobe. Tar age ${mb} MB purono temp file delete korbe? Cancel dile temp delete hobe na.`,
    latest: "Tumi latest version-e acho: v",
    newVersion: (v) => `Notun version ache: v${v}. GitHub Releases theke download koro.`,
    updateFail: "Update check kora gelo na (internet/GitHub).",
  },
  en: {
    tagline: "Make your HDD faster with extra RAM", pinned: "Pinned in RAM",
    cachedRamNote: "Standby cache (not shown as In use in Task Manager)",
    refresh: "Refresh", measure: "Measure speed", benchNote: "Disk (unbuffered) → RAM",
    folders: "Cache folders", addFolder: "➕ Add folder",
    noFolder: "No folder added yet. Add a game / software / project folder from your HDD.",
    settings: "Settings", profile: "Profile", cacheSize: "Cache size",
    maxFile: "Max file (MB)", refreshMin: "Refresh (minutes)",
    autoCache: "Auto-cache on launch", autostart: "Start with Windows",
    gameMode: "Game Mode (auto cache when a game runs, never trim)",
    etw: "ETW usage learning (needs admin)",
    start: "▶ Start Cache", stop: "⏹ Stop", releaseAll: "Release all",
    updateCheck: "Check for updates", topFiles: "Top files in RAM",
    noTopFiles: "Start the cache to see files here. You can also drag a folder onto the app.",
    skipped: "Skipped (did not fit budget)", noSkipped: "Nothing was skipped.",
    note: "Note: This is a file-level RAM cache, not a driver-level block cache like PrimoCache. Press Release all before updating pinned games/software.",
    running: "● Running", busy: "● Caching...", off: "● Stopped",
    times: "times", remove: "Remove",
    boostWarn: "RAM Boost asks other apps to release RAM. Games and the foreground app are skipped, but some apps may stutter briefly. Continue?",
    dangerWarn: "This looks like a whole drive or a system folder. Caching it will be slow and use lots of RAM. Add it anyway?",
    tempAsk: (mb) => `Optimize will boost RAM and refresh the cache. Delete ${mb} MB of old temp files first? Cancel keeps temp files.`,
    latest: "You are on the latest version: v",
    newVersion: (v) => `A new version is available: v${v}. Download it from GitHub Releases.`,
    updateFail: "Could not check for updates (internet/GitHub).",
  },
};
const t = () => I18N[settings && settings.language === "en" ? "en" : "bn"];

function applyLanguage(lang) {
  document.querySelectorAll("[data-i18n]").forEach((el) => {
    const key = el.dataset.i18n;
    if (I18N[lang] && I18N[lang][key]) el.textContent = I18N[lang][key];
  });
  $("langBtn").textContent = lang === "bn" ? "English" : "বাংলা";
}

async function loadSettings() {
  settings = await invoke("get_settings");
  $("profile").value = settings.profile;
  $("cacheGb").value = settings.cache_gb;
  $("cacheGbVal").textContent = Number(settings.cache_gb).toFixed(1) + " GB";
  $("maxFileMb").value = settings.max_file_mb;
  $("refreshMin").value = settings.refresh_min;
  $("autoCache").checked = settings.auto_cache;
  $("gameMode").checked = !!settings.game_mode;
  $("etwLearning").checked = !!settings.etw_learning;
  applyLanguage(settings.language || "bn");
  renderFolders();
  try {
    const { isEnabled } = window.__TAURI__.autostart;
    $("autostart").checked = await isEnabled();
  } catch (e) { /* autostart plugin unavailable in dev */ }
}

function renderFolders() {
  const list = $("folderList");
  list.innerHTML = "";
  $("noFolder").style.display = settings.folders.length ? "none" : "block";
  for (const folder of settings.folders) {
    const li = document.createElement("li");
    const span = document.createElement("span");
    span.textContent = "📁 " + folder;
    const btn = document.createElement("button");
    btn.className = "small";
    btn.textContent = t().remove;
    btn.onclick = async () => {
      settings = await invoke("remove_folder", { path: folder });
      renderFolders();
    };
    li.append(span, btn);
    list.appendChild(li);
  }
}

async function saveSettings() {
  settings.profile = $("profile").value;
  settings.cache_gb = parseFloat($("cacheGb").value);
  settings.max_file_mb = parseInt($("maxFileMb").value, 10) || 512;
  settings.refresh_min = parseInt($("refreshMin").value, 10) || 10;
  settings.auto_cache = $("autoCache").checked;
  settings.game_mode = $("gameMode").checked;
  settings.etw_learning = $("etwLearning").checked;
  await invoke("save_settings", { settings });
  // Profile presets change real values on the backend; reload to show them.
  await loadSettings();
}

function drawChart() {
  const canvas = $("ramChart");
  const ctx = canvas.getContext("2d");
  ctx.clearRect(0, 0, canvas.width, canvas.height);
  if (ramHistory.length < 2) return;
  ctx.beginPath();
  ramHistory.forEach((v, i) => {
    const x = (i / (ramHistory.length - 1)) * canvas.width;
    const y = canvas.height - (v / 100) * (canvas.height - 4) - 2;
    i === 0 ? ctx.moveTo(x, y) : ctx.lineTo(x, y);
  });
  ctx.strokeStyle = "#2dd4bf";
  ctx.lineWidth = 2;
  ctx.stroke();
}

function renderList(id, emptyId, items, prefix) {
  const el = $(id);
  const key = (items || []).join("|");
  if (el.dataset.v === key) return;
  el.dataset.v = key;
  el.innerHTML = "";
  for (const item of items || []) {
    const li = document.createElement("li");
    li.textContent = prefix + item;
    el.appendChild(li);
  }
  $(emptyId).style.display = (items || []).length ? "none" : "block";
}

async function refreshStatus() {
  try {
    const s = await invoke("get_status");
    const pill = $("statusPill");
    if (s.game_detected) { pill.textContent = "🎮 Game Mode: " + s.game_detected; pill.className = "pill busy"; }
    else if (s.busy) { pill.textContent = t().busy; pill.className = "pill busy"; }
    else if (s.running) { pill.textContent = t().running; pill.className = "pill on"; }
    else { pill.textContent = t().off; pill.className = "pill off"; }

    const usedPct = s.total_ram ? (s.used_ram / s.total_ram) * 100 : 0;
    $("ramText").textContent = fmtGB(s.used_ram) + " / " + fmtGB(s.total_ram) + " (free " + fmtGB(s.free_ram) + ")";
    $("ramBar").style.width = usedPct + "%";
    ramHistory.push(usedPct);
    if (ramHistory.length > 40) ramHistory.shift();
    drawChart();

    $("cachedText").textContent =
      s.pinned_files + " file • " + fmtMB(s.pinned_bytes) +
      (s.locked_bytes ? " (locked " + fmtMB(s.locked_bytes) + ")" : "");
    $("pinModeText").textContent = s.pin_mode || "—";
    const pct = s.progress_total ? (s.progress_done / s.progress_total) * 100 : 0;
    $("progressBar").style.width = pct + "%";
    $("progressText").textContent = s.busy && s.progress_total
      ? s.progress_done + " / " + s.progress_total : "";
    $("cachedRamText").textContent = fmtGB(s.cached_ram || 0);
    $("refreshText").textContent = s.refresh_count + " " + t().times;
    $("etwText").textContent = "ETW: " + (s.etw_status || "—") +
      " | opened-pinned: " + (s.opened_pinned || "not available");
    $("startBtn").disabled = s.running;
    $("stopBtn").disabled = !s.running;
    renderList("topFiles", "noTopFiles", s.top_files, "⚡ ");
    renderList("skippedFiles", "noSkipped", s.skipped_files, "⏭ ");

    const logEl = $("log");
    const text = s.log.join("\n");
    if (logEl.textContent !== text) {
      logEl.textContent = text;
      logEl.scrollTop = logEl.scrollHeight;
    }
  } catch (e) {
    console.error(e);
  }
}

function looksDangerous(path) {
  const p = path.toLowerCase().replace(/\//g, "\\").replace(/\\+$/, "");
  if (/^[a-z]:$/.test(p)) return true;
  return ["\\windows", "\\program files", "\\program files (x86)", "\\programdata"]
    .some((s) => p.endsWith(s) || p.includes(s + "\\"));
}

async function addFolderPath(path) {
  if (looksDangerous(path) && !confirm(t().dangerWarn)) return;
  settings = await invoke("add_folder", { path });
  renderFolders();
}

$("addFolderBtn").onclick = async () => {
  const selected = await window.__TAURI__.dialog.open({ directory: true, multiple: false });
  if (selected) await addFolderPath(selected);
};
$("startBtn").onclick = async () => { await saveSettings(); await invoke("start_cache"); refreshStatus(); };
$("stopBtn").onclick = async () => { await invoke("stop_cache"); refreshStatus(); };
$("releaseBtn").onclick = async () => { await invoke("release_all"); refreshStatus(); };
$("boostBtn").onclick = async () => {
  if (!confirm(t().boostWarn)) return;
  const btn = $("boostBtn");
  btn.disabled = true;
  btn.textContent = "🚀 Boost hocche...";
  try {
    const r = await invoke("ram_boost");
    btn.textContent = "🚀 " + Math.round(r.freed_mb) + " MB mukto!";
  } catch (e) {
    btn.textContent = "🚀 RAM Boost";
    console.error(e);
  }
  setTimeout(() => { btn.disabled = false; btn.textContent = "🚀 RAM Boost"; }, 3500);
  refreshStatus();
};
$("optimizeBtn").onclick = async () => {
  const btn = $("optimizeBtn");
  btn.disabled = true;
  try {
    const tempMb = Math.round(await invoke("temp_cleanup_size"));
    const deleteTemp = tempMb > 0 && confirm(t().tempAsk(tempMb));
    btn.textContent = "✨ Optimize hocche...";
    const r = await invoke("optimize", { deleteTemp });
    btn.textContent = "✨ " + r.message;
  } catch (e) { console.error(e); }
  setTimeout(() => { btn.disabled = false; btn.textContent = "✨ One-click Optimize"; }, 5000);
  refreshStatus();
};
$("updateBtn").onclick = async () => {
  try {
    const res = await fetch(
      "https://api.github.com/repos/thisishpprinter-ux/turboram-cache/releases/latest"
    );
    if (!res.ok) throw new Error("http " + res.status);
    const data = await res.json();
    const latest = String(data.tag_name || "").replace(/^v/, "");
    if (latest && latest !== APP_VERSION) {
      alert(t().newVersion(latest));
      window.open(data.html_url, "_blank");
    } else {
      alert(t().latest + APP_VERSION);
    }
  } catch (e) {
    alert(t().updateFail);
  }
};
$("benchBtn").onclick = async () => {
  $("benchText").textContent = "Mapchi...";
  try {
    const r = await invoke("benchmark");
    $("benchText").textContent =
      Math.round(r.first_mb_per_sec) + " → " + Math.round(r.warm_mb_per_sec) + " MB/s";
  } catch (e) {
    $("benchText").textContent = String(e);
  }
};
$("cacheGb").oninput = () => {
  $("cacheGbVal").textContent = Number($("cacheGb").value).toFixed(1) + " GB";
};
for (const id of ["profile", "cacheGb", "maxFileMb", "refreshMin", "autoCache", "gameMode", "etwLearning"]) {
  $(id).addEventListener("change", saveSettings);
}
$("autostart").addEventListener("change", async (e) => {
  try {
    const autostart = window.__TAURI__.autostart;
    if (e.target.checked) await autostart.enable();
    else await autostart.disable();
  } catch (err) { console.error(err); }
});
$("langBtn").onclick = async () => {
  settings.language = settings.language === "en" ? "bn" : "en";
  applyLanguage(settings.language);
  renderFolders();
  await invoke("save_settings", { settings });
};

try {
  window.__TAURI__.webviewWindow.getCurrentWebviewWindow().onDragDropEvent(async (event) => {
    if (event.payload.type === "drop") {
      for (const path of event.payload.paths || []) {
        await addFolderPath(path);
      }
    }
  });
} catch (e) { console.error(e); }

loadSettings().then(refreshStatus);
setInterval(refreshStatus, 1000);
