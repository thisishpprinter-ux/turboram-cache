const invoke = window.__TAURI__.core.invoke;
const $ = (id) => document.getElementById(id);
let settings = null;
let status = null;

const fmtGB = (b) => (b / 1073741824).toFixed(1) + " GB";
const fmtMB = (b) => Math.round(b / 1048576) + " MB";
const fmtSize = (b) => (b >= 1073741824 ? fmtGB(b) : fmtMB(b));

const PROFILES = {
  balanced: { cache_gb: 2, refresh_min: 10, max_file_mb: 512 },
  game: { cache_gb: 4, refresh_min: 5, max_file_mb: 1024 },
  study: { cache_gb: 1, refresh_min: 15, max_file_mb: 256 },
  office: { cache_gb: 2, refresh_min: 10, max_file_mb: 512 },
};

document.querySelectorAll(".nav").forEach((btn) => {
  btn.onclick = () => {
    document.querySelectorAll(".nav").forEach((b) => b.classList.toggle("active", b === btn));
    document.querySelectorAll(".page").forEach((p) =>
      p.classList.toggle("active", p.id === "page-" + btn.dataset.page));
    if (btn.dataset.page === "folders") refreshFolders();
  };
});

function profileForValues() {
  for (const [name, p] of Object.entries(PROFILES)) {
    if (Number(settings.cache_gb) === p.cache_gb &&
        Number(settings.refresh_min) === p.refresh_min &&
        Number(settings.max_file_mb) === p.max_file_mb) return name;
  }
  return "custom";
}

async function loadSettings() {
  settings = await invoke("get_settings");
  $("cacheGb").value = settings.cache_gb;
  $("cacheGbVal").textContent = Number(settings.cache_gb).toFixed(1) + " GB";
  $("maxFileMb").value = settings.max_file_mb;
  $("refreshMin").value = settings.refresh_min;
  $("autoCache").checked = settings.auto_cache;
  $("glassIntensity").value = settings.glass_intensity ?? 50;
  applyGlass(settings.glass_intensity ?? 50);
  $("profile").value = profileForValues();
  try {
    $("autostart").checked = await window.__TAURI__.autostart.isEnabled();
  } catch (e) { /* plugin unavailable in dev */ }
}

async function saveSettings() {
  settings.cache_gb = parseFloat($("cacheGb").value);
  settings.max_file_mb = parseInt($("maxFileMb").value, 10) || 512;
  settings.refresh_min = parseInt($("refreshMin").value, 10) || 10;
  settings.auto_cache = $("autoCache").checked;
  settings.glass_intensity = parseInt($("glassIntensity").value, 10) || 0;
  settings.profile = profileForValues();
  $("profile").value = settings.profile;
  await invoke("save_settings", { settings });
}

async function refreshFolders() {
  try {
    const rows = await invoke("folder_stats");
    const tbody = $("folderRows");
    tbody.innerHTML = "";
    $("emptyFolders").style.display = rows.length ? "none" : "block";
    for (const row of rows) {
      const tr = document.createElement("tr");
      const tdOn = document.createElement("td");
      const toggle = document.createElement("input");
      toggle.type = "checkbox";
      toggle.checked = row.enabled;
      toggle.title = "Cache this folder";
      toggle.onchange = async () => {
        settings = await invoke("set_folder_enabled", { path: row.path, enabled: toggle.checked });
        refreshFolders();
        refreshStatus();
      };
      tdOn.appendChild(toggle);
      tr.appendChild(tdOn);
      const cells = [row.path, fmtSize(row.size_bytes),
        row.files_in_ram ? fmtSize(row.in_ram_bytes) + " (" + row.files_in_ram + " files)" : "—",
        row.enabled ? row.status : "Off"];
      cells.forEach((text, i) => {
        const td = document.createElement("td");
        td.textContent = text;
        if (i === 0) td.className = "path";
        tr.appendChild(td);
      });
      const tdExe = document.createElement("td");
      const exeBtn = document.createElement("button");
      exeBtn.textContent = row.exe ? row.exe.split("\\").pop() : "Choose .exe";
      exeBtn.title = row.exe || "Load this folder when an app starts";
      exeBtn.onclick = async () => {
        if (row.exe) {
          const clear = await window.__TAURI__.dialog.confirm(
            "Remove the linked app for this folder?",
            { title: "TurboRAM Cache", kind: "info" });
          if (clear) {
            settings = await invoke("set_folder_exe", { path: row.path, exe: "" });
            refreshFolders();
          }
          return;
        }
        const selected = await window.__TAURI__.dialog.open({
          multiple: false,
          filters: [{ name: "App", extensions: ["exe"] }],
        });
        if (selected) {
          settings = await invoke("set_folder_exe", { path: row.path, exe: selected });
          refreshFolders();
        }
      };
      tdExe.appendChild(exeBtn);
      tr.appendChild(tdExe);
      const td = document.createElement("td");
      const btn = document.createElement("button");
      btn.textContent = "Remove";
      btn.onclick = async () => {
        settings = await invoke("remove_folder", { path: row.path });
        refreshFolders();
        refreshStatus();
      };
      td.appendChild(btn);
      tr.appendChild(td);
      tbody.appendChild(tr);
    }
  } catch (e) { console.error(e); }
}

function renderList(id, emptyId, items) {
  const el = $(id);
  const key = (items || []).join("|");
  if (el.dataset.v === key) return;
  el.dataset.v = key;
  el.innerHTML = "";
  for (const item of items || []) {
    const li = document.createElement("li");
    li.textContent = item;
    el.appendChild(li);
  }
  $(emptyId).style.display = (items || []).length ? "none" : "block";
}

async function refreshStatus() {
  try {
    status = await invoke("get_status");
    const s = status;
    $("statusLine").textContent = "Status: " +
      (s.busy ? "Loading files into RAM" : s.running ? "Running" : "Stopped");
    const main = $("mainBtn");
    main.textContent = s.running ? "Stop" : "Start cache";
    $("inRam").textContent = fmtSize(s.pinned_bytes);
    $("inRamSub").textContent = "of " + Number(settings.cache_gb).toFixed(1) + " GB budget";
    $("fileCount").textContent = s.pinned_files;
    $("pinMode").textContent = s.pin_mode || "Not started";
    $("locked").textContent = fmtSize(s.locked_bytes);
    $("winCache").textContent = fmtGB(s.cached_ram || 0);
    const pct = s.progress_total ? (s.progress_done / s.progress_total) * 100 : (s.running ? 100 : 0);
    $("progressBar").style.width = pct + "%";
    $("progressText").textContent = s.busy && s.progress_total
      ? s.progress_done + " of " + s.progress_total + " files"
      : s.running ? "Ready" : "Idle";
    const usedPct = s.total_ram ? (s.used_ram / s.total_ram) * 100 : 0;
    $("ramBar").style.width = usedPct + "%";
    $("ramText").textContent = fmtGB(s.used_ram) + " used of " + fmtGB(s.total_ram) +
      " (" + fmtGB(s.free_ram) + " available)";
    // Cache size limit based on this PC's RAM: at most half of total.
    const maxGb = Math.max(0.5, Math.floor((s.total_ram / 1073741824 / 2) * 2) / 2);
    $("cacheGb").max = maxGb;
    $("cacheLimitNote").textContent =
      "This PC has " + fmtGB(s.total_ram) + " RAM, so the cache is limited to " + maxGb.toFixed(1) + " GB.";
    renderList("topFiles", "noTop", s.top_files);
    renderList("skippedFiles", "noSkipped", s.skipped_files);
    const logEl = $("log");
    const text = s.log.join("\n");
    if (logEl.textContent !== text) {
      logEl.textContent = text;
      logEl.scrollTop = logEl.scrollHeight;
    }
  } catch (e) { console.error(e); }
}

function looksDangerous(path) {
  const p = path.toLowerCase().replace(/\//g, "\\").replace(/\\+$/, "");
  if (/^[a-z]:$/.test(p)) return true;
  return ["\\windows", "\\program files", "\\program files (x86)", "\\programdata"]
    .some((s) => p.endsWith(s) || p.includes(s + "\\"));
}

async function addFolderPath(path) {
  if (looksDangerous(path)) {
    const ok = await window.__TAURI__.dialog.confirm(
      "This looks like a whole drive or a system folder. Caching it will be slow and use a lot of RAM. Add it anyway?",
      { title: "TurboRAM Cache", kind: "warning" }
    );
    if (!ok) return;
  }
  settings = await invoke("add_folder", { path });
  refreshFolders();
}

$("addFolderBtn").onclick = async () => {
  const selected = await window.__TAURI__.dialog.open({ directory: true, multiple: false });
  if (selected) await addFolderPath(selected);
};
$("mainBtn").onclick = async () => {
  if (status && status.running) {
    await invoke("stop_cache");
  } else {
    await saveSettings();
    await invoke("start_cache");
  }
  refreshStatus();
  refreshFolders();
};
$("releaseBtn").onclick = async () => {
  await invoke("release_all");
  refreshStatus();
  refreshFolders();
};
$("benchBtn").onclick = async () => {
  $("benchText").textContent = "Measuring...";
  try {
    const r = await invoke("benchmark");
    $("benchText").textContent = "Disk " + Math.round(r.first_mb_per_sec) +
      " MB/s, RAM " + Math.round(r.warm_mb_per_sec) + " MB/s";
  } catch (e) {
    $("benchText").textContent = String(e);
  }
};
$("updateBtn").onclick = async () => {
  $("updateText").textContent = "Checking...";
  try {
    const r = await invoke("check_update");
    $("updateText").textContent = r.message;
    if (r.update_available && r.url) {
      const ok = await window.__TAURI__.dialog.confirm(
        r.message + " Open the download page?",
        { title: "TurboRAM Cache", kind: "info" }
      );
      if (ok) await window.__TAURI__.opener.openUrl(r.url);
    }
  } catch (e) {
    $("updateText").textContent = String(e);
  }
};
$("profile").addEventListener("change", async (e) => {
  const preset = PROFILES[e.target.value];
  if (!preset) return;
  $("cacheGb").value = preset.cache_gb;
  $("cacheGbVal").textContent = preset.cache_gb.toFixed(1) + " GB";
  $("refreshMin").value = preset.refresh_min;
  $("maxFileMb").value = preset.max_file_mb;
  await saveSettings();
});
$("cacheGb").oninput = () => {
  $("cacheGbVal").textContent = Number($("cacheGb").value).toFixed(1) + " GB";
};
for (const id of ["cacheGb", "maxFileMb", "refreshMin", "autoCache"]) {
  $(id).addEventListener("change", saveSettings);
}
$("autostart").addEventListener("change", async (e) => {
  try {
    if (e.target.checked) await window.__TAURI__.autostart.enable();
    else await window.__TAURI__.autostart.disable();
  } catch (err) { console.error(err); }
});

try {
  window.__TAURI__.webviewWindow.getCurrentWebviewWindow().onDragDropEvent(async (event) => {
    if (event.payload.type === "drop") {
      for (const path of event.payload.paths || []) {
        await addFolderPath(path);
      }
    }
  });
} catch (e) { console.error(e); }

$("boostBtn").onclick = async () => {
  const ok = await window.__TAURI__.dialog.confirm(
    "RAM Boost asks background apps to release RAM. Apps you can see are skipped. Other apps may be briefly slower when you return to them. Continue?",
    { title: "TurboRAM Cache", kind: "warning" });
  if (!ok) return;
  $("benchText").textContent = "Boosting...";
  try {
    const r = await invoke("ram_boost");
    $("benchText").textContent = r.message;
  } catch (e) {
    $("benchText").textContent = String(e);
  }
  refreshStatus();
};
$("reportBtn").onclick = async () => {
  try {
    const report = await invoke("copy_report");
    await navigator.clipboard.writeText(report);
    $("reportText").textContent = "Report copied. Paste it anywhere.";
  } catch (e) {
    $("reportText").textContent = String(e);
  }
};
function applyGlass(value) {
  document.documentElement.style.setProperty("--glass", value / 100);
  $("glassVal").textContent = value + "%";
}
$("glassIntensity").oninput = () => applyGlass(Number($("glassIntensity").value));
$("glassIntensity").addEventListener("change", saveSettings);
document.addEventListener("pointermove", (e) => {
  const el = e.target.closest("button, .nav");
  if (!el) return;
  const rect = el.getBoundingClientRect();
  el.style.setProperty("--mx", ((e.clientX - rect.left) / rect.width * 100) + "%");
  el.style.setProperty("--my", ((e.clientY - rect.top) / rect.height * 100) + "%");
});
document.addEventListener("click", (e) => {
  const el = e.target.closest("button, .nav");
  if (!el || window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
  const rect = el.getBoundingClientRect();
  const ripple = document.createElement("span");
  ripple.className = "ripple";
  const size = Math.max(rect.width, rect.height);
  ripple.style.width = ripple.style.height = size + "px";
  ripple.style.left = (e.clientX - rect.left - size / 2) + "px";
  ripple.style.top = (e.clientY - rect.top - size / 2) + "px";
  el.appendChild(ripple);
  setTimeout(() => ripple.remove(), 500);
});
const history = { cpu: [], ram: [], read: [], write: [] };
function drawGraph(id, data, max) {
  const canvas = $(id);
  const ctx = canvas.getContext("2d");
  ctx.clearRect(0, 0, canvas.width, canvas.height);
  if (data.length < 2) return;
  ctx.strokeStyle = "#4cc2ff";
  ctx.lineWidth = 2;
  ctx.beginPath();
  data.forEach((value, i) => {
    const x = (i / 59) * canvas.width;
    const y = canvas.height - Math.min(value / max, 1) * (canvas.height - 4) - 2;
    if (i === 0) ctx.moveTo(x, y); else ctx.lineTo(x, y);
  });
  ctx.stroke();
}
async function refreshMetrics() {
  if (document.hidden) return;
  try {
    const m = await invoke("get_metrics");
    const ramPct = m.ram_total ? (m.ram_used / m.ram_total) * 100 : 0;
    history.cpu.push(m.cpu_percent);
    history.ram.push(ramPct);
    history.read.push(m.disk_read_mb_s ?? 0);
    history.write.push(m.disk_write_mb_s ?? 0);
    for (const key of Object.keys(history)) {
      if (history[key].length > 60) history[key].shift();
    }
    $("cpuVal").textContent = Math.round(m.cpu_percent) + "%";
    $("ramVal").textContent = Math.round(ramPct) + "%";
    $("diskReadVal").textContent = m.disk_read_mb_s == null
      ? "Not available" : m.disk_read_mb_s.toFixed(1) + " MB/s";
    $("diskWriteVal").textContent = m.disk_write_mb_s == null
      ? "Not available" : m.disk_write_mb_s.toFixed(1) + " MB/s";
    drawGraph("cpuGraph", history.cpu, 100);
    drawGraph("ramGraph", history.ram, 100);
    drawGraph("diskReadGraph", history.read, Math.max(10, ...history.read));
    drawGraph("diskWriteGraph", history.write, Math.max(10, ...history.write));
  } catch (e) { console.error(e); }
}
loadSettings().then(() => { refreshStatus(); refreshFolders(); refreshMetrics(); });
setInterval(refreshStatus, 1000);
setInterval(refreshMetrics, 1000);
