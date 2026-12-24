const invoke = window.__TAURI__.core.invoke;
const $ = (id) => document.getElementById(id);
const ramHistory = [];
let settings = null;

const fmtGB = (bytes) => (bytes / 1073741824).toFixed(1) + " GB";
const fmtMB = (bytes) => Math.round(bytes / 1048576) + " MB";

async function loadSettings() {
  settings = await invoke("get_settings");
  $("profile").value = settings.profile;
  $("cacheGb").value = settings.cache_gb;
  $("cacheGbVal").textContent = Number(settings.cache_gb).toFixed(1) + " GB";
  $("maxFileMb").value = settings.max_file_mb;
  $("refreshMin").value = settings.refresh_min;
  $("autoCache").checked = settings.auto_cache;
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
    btn.textContent = "Remove";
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
  await invoke("save_settings", { settings });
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

async function refreshStatus() {
  try {
    const s = await invoke("get_status");
    const pill = $("statusPill");
    if (s.busy) { pill.textContent = "● Cache hocche..."; pill.className = "pill busy"; }
    else if (s.running) { pill.textContent = "● Cholche"; pill.className = "pill on"; }
    else { pill.textContent = "● Bondho"; pill.className = "pill off"; }

    const usedPct = s.total_ram ? (s.used_ram / s.total_ram) * 100 : 0;
    $("ramText").textContent = fmtGB(s.used_ram) + " / " + fmtGB(s.total_ram) + " (free " + fmtGB(s.free_ram) + ")";
    $("ramBar").style.width = usedPct + "%";
    ramHistory.push(usedPct);
    if (ramHistory.length > 40) ramHistory.shift();
    drawChart();

    $("cachedText").textContent = s.cached_files + " file • " + fmtMB(s.cached_bytes);
    $("speedText").textContent = s.last_mb_per_sec
      ? "Shesh goti: " + Math.round(s.last_mb_per_sec) + " MB/s"
      : "Goti: — MB/s";
    $("refreshText").textContent = s.refresh_count + " bar";
    $("cachedRamText").textContent = fmtGB(s.cached_ram || 0);
    $("startBtn").disabled = s.running;
    $("stopBtn").disabled = !s.running;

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

$("addFolderBtn").onclick = async () => {
  const selected = await window.__TAURI__.dialog.open({ directory: true, multiple: false });
  if (selected) {
    settings = await invoke("add_folder", { path: selected });
    renderFolders();
  }
};
$("startBtn").onclick = async () => { await saveSettings(); await invoke("start_cache"); refreshStatus(); };
$("stopBtn").onclick = async () => { await invoke("stop_cache"); refreshStatus(); };
$("boostBtn").onclick = async () => {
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
$("clearBtn").onclick = async () => { await invoke("clear_cache"); refreshStatus(); };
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
for (const id of ["profile", "cacheGb", "maxFileMb", "refreshMin", "autoCache"]) {
  $(id).addEventListener("change", saveSettings);
}
$("autostart").addEventListener("change", async (e) => {
  try {
    const autostart = window.__TAURI__.autostart;
    if (e.target.checked) await autostart.enable();
    else await autostart.disable();
  } catch (err) { console.error(err); }
});
$("themeBtn").onclick = () => {
  document.body.classList.toggle("dark");
  $("themeBtn").textContent = document.body.classList.contains("dark") ? "☀️" : "🌙";
};

loadSettings().then(refreshStatus);
setInterval(refreshStatus, 1000);
