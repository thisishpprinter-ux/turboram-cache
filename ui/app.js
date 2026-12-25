const invoke = window.__TAURI__.core.invoke;
const $ = (id) => document.getElementById(id);
const MB = 1048576, GB = 1073741824;
let settings = null, status = null, maxCacheGb = 8, suggestedGb = 2;

function fmt(bytes) {
  if (!bytes) return "0 MB";
  if (bytes >= GB) return (bytes / GB).toFixed(2) + " GB";
  return Math.round(bytes / MB) + " MB";
}
function esc(text) {
  const d = document.createElement("div");
  d.textContent = text ?? "";
  return d.innerHTML;
}

// Glass shine follows the mouse (intensity from Settings).
document.addEventListener("pointermove", (e) => {
  const btn = e.target.closest("button");
  if (!btn) return;
  const r = btn.getBoundingClientRect();
  btn.style.setProperty("--mx", ((e.clientX - r.left) / r.width * 100) + "%");
  btn.style.setProperty("--my", ((e.clientY - r.top) / r.height * 100) + "%");
});

// Pages
document.querySelectorAll(".nav").forEach((btn) => {
  btn.addEventListener("click", () => {
    document.querySelectorAll(".nav").forEach((b) => b.classList.toggle("active", b === btn));
    document.querySelectorAll(".page").forEach((p) =>
      p.classList.toggle("active", p.id === "page-" + btn.dataset.page));
    if (btn.dataset.page === "home") refreshCards();
  });
});

async function pickFolder(title) {
  try {
    const picked = await window.__TAURI__.dialog.open({
      directory: true, multiple: false, title,
    });
    return picked || null;
  } catch (e) { return null; }
}

async function setMode(mode) {
  settings = await invoke("set_mode", { mode });
  renderMode();
  refreshStatus();
}
function renderMode() {
  const smart = !settings || settings.mode !== "manual";
  $("modeSmart").classList.toggle("active", smart);
  $("modeManual").classList.toggle("active", !smart);
}
$("modeSmart").addEventListener("click", () => setMode("smart"));
$("modeManual").addEventListener("click", () => setMode("manual"));

$("mainBtn").addEventListener("click", async () => {
  if (status && (status.running || status.paused)) await invoke("stop_cache");
  else await invoke("start_cache");
  refreshStatus();
});
$("pauseBtn").addEventListener("click", async () => {
  if (status && status.paused) await invoke("resume_cache");
  else await invoke("pause_cache");
  refreshStatus();
});
$("releaseBtn").addEventListener("click", async () => {
  await invoke("release_all");
  refreshStatus();
});
$("boostBtn").addEventListener("click", async () => {
  $("boostBtn").disabled = true;
  try {
    const report = await invoke("ram_boost");
    $("statusLine").textContent = report;
  } catch (e) { $("statusLine").textContent = "RAM Boost failed: " + e; }
  $("boostBtn").disabled = false;
  refreshStatus();
});

$("addDriveBtn").addEventListener("click", async () => {
  const picked = await pickFolder("Choose a drive (for example H:)");
  if (!picked) return;
  // Normalise to the drive root, e.g. H:\
  const root = /^[a-zA-Z]:/.test(picked) ? picked.slice(0, 2) + "\\" : picked;
  settings = await invoke("add_drive", { path: root });
  refreshCards(); refreshStatus();
});
$("addFolderBtn").addEventListener("click", async () => {
  const picked = await pickFolder("Choose a folder to keep in RAM");
  if (!picked) return;
  settings = await invoke("add_folder", { path: picked });
  refreshCards(); refreshStatus();
});

async function refreshCards() {
  let cards = [];
  try { cards = await invoke("folder_stats"); } catch (e) { return; }
  const box = $("driveCards");
  $("emptyDrives").style.display = cards.length ? "none" : "block";
  box.innerHTML = cards.map((c) => {
    const pct = c.size_bytes ? Math.min(100, c.in_ram_bytes / c.size_bytes * 100) : 0;
    const offset = 163 - 163 * pct / 100;
    return `<div class="card ${c.enabled ? "" : "off"}">
      <div class="ring"><svg viewBox="0 0 60 60">
        <circle class="bg" cx="30" cy="30" r="26"></circle>
        <circle class="fg" cx="30" cy="30" r="26" stroke-dashoffset="${offset}"></circle>
      </svg><b>${pct < 1 && c.in_ram_bytes ? "<1" : Math.round(pct)}%</b></div>
      <div class="meta">
        <strong title="${esc(c.path)}">${esc(c.path)}</strong>
        <span><span class="chip">${c.is_drive ? "Drive" : "Folder"} · ${esc(c.kind)}</span> ${esc(c.status)}</span>
        <span>${fmt(c.in_ram_bytes)} in RAM · ${c.files_in_ram} files${c.is_drive ? ` · ${fmt(c.free_bytes)} free of ${fmt(c.total_bytes)}` : " · " + fmt(c.size_bytes) + " total"}</span>
        <div class="row gap" style="margin-top:.45rem">
          <button data-act="toggle" data-path="${esc(c.path)}" data-drive="${c.is_drive}" data-on="${c.enabled}">${c.enabled ? "Turn off" : "Turn on"}</button>
          <button data-act="remove" data-path="${esc(c.path)}" data-drive="${c.is_drive}">Remove</button>
        </div>
      </div></div>`;
  }).join("");
  box.querySelectorAll("button").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const path = btn.dataset.path, isDrive = btn.dataset.drive === "true";
      if (btn.dataset.act === "toggle") {
        const enabled = btn.dataset.on !== "true";
        settings = await invoke(isDrive ? "set_drive_enabled" : "set_folder_enabled",
          { path, enabled });
      } else {
        settings = await invoke(isDrive ? "remove_drive" : "remove_folder", { path });
      }
      refreshCards(); refreshStatus();
    });
  });
}

function renderRules() {
  const render = (el, items, list) => {
    el.innerHTML = items.length
      ? items.map((item) => `<li><span class="path">${esc(item)}</span>
          <button data-list="${list}" data-entry="${esc(item)}">Remove</button></li>`).join("")
      : `<li><span class="why">Nothing here yet.</span></li>`;
    el.querySelectorAll("button").forEach((btn) =>
      btn.addEventListener("click", async () => {
        settings = await invoke("remove_rule",
          { list: btn.dataset.list, entry: btn.dataset.entry });
        renderRules();
      }));
  };
  render($("alwaysList"), settings.always_keep || [], "always");
  render($("neverList"), settings.never_cache || [], "never");
}
async function addRule(list, input) {
  const entry = input.value.trim();
  if (!entry) return;
  settings = await invoke("add_rule", { list, entry });
  input.value = "";
  renderRules(); refreshStatus();
}
$("alwaysAdd").addEventListener("click", () => addRule("always", $("alwaysInput")));
$("neverAdd").addEventListener("click", () => addRule("never", $("neverInput")));
$("alwaysPick").addEventListener("click", async () => {
  const picked = await pickFolder("Always keep this folder");
  if (picked) { $("alwaysInput").value = picked; addRule("always", $("alwaysInput")); }
});
$("neverPick").addEventListener("click", async () => {
  const picked = await pickFolder("Never cache this folder");
  if (picked) { $("neverInput").value = picked; addRule("never", $("neverInput")); }
});

function renderSettings() {
  $("cacheGb").value = settings.cache_gb;
  $("cacheGbVal").textContent = Number(settings.cache_gb).toFixed(1) + " GB";
  $("cacheLimitNote").textContent =
    `Suggested for your PC: ${suggestedGb.toFixed(1)} GB (25% of RAM). ` +
    `Maximum safe here: ${maxCacheGb.toFixed(1)} GB. Windows always keeps free RAM.`;
  $("autoCache").checked = !!settings.auto_cache;
  $("learning").checked = settings.learning !== false;
  $("glassIntensity").value = settings.glass_intensity ?? 50;
  $("glassVal").textContent = ($("glassIntensity").value) + "%";
  document.documentElement.style.setProperty("--glass",
    ($("glassIntensity").value / 100).toString());
  renderMode();
  renderRules();
}
async function saveSettings() {
  settings.cache_gb = parseFloat($("cacheGb").value);
  settings.auto_cache = $("autoCache").checked;
  settings.learning = $("learning").checked;
  settings.glass_intensity = parseInt($("glassIntensity").value, 10);
  await invoke("save_settings", { settings });
}
$("cacheGb").addEventListener("input", () => {
  $("cacheGbVal").textContent = Number($("cacheGb").value).toFixed(1) + " GB";
});
$("cacheGb").addEventListener("change", saveSettings);
$("autoCache").addEventListener("change", saveSettings);
$("learning").addEventListener("change", saveSettings);
$("glassIntensity").addEventListener("input", () => {
  $("glassVal").textContent = $("glassIntensity").value + "%";
  document.documentElement.style.setProperty("--glass",
    ($("glassIntensity").value / 100).toString());
});
$("glassIntensity").addEventListener("change", saveSettings);
$("autostart").addEventListener("change", async () => {
  try {
    if ($("autostart").checked) await window.__TAURI__.autostart.enable();
    else await window.__TAURI__.autostart.disable();
  } catch (e) { /* plugin unavailable */ }
});
$("adminBtn").addEventListener("click", async () => {
  try { await invoke("restart_as_admin"); }
  catch (e) { $("learningText").textContent = String(e); }
});
$("reportBtn").addEventListener("click", async () => {
  const report = await invoke("copy_report");
  try {
    await navigator.clipboard.writeText(report);
    $("reportText").textContent = "Copied.";
  } catch (e) { $("reportText").textContent = report; }
});
$("updateBtn").addEventListener("click", async () => {
  $("updateText").textContent = "Checking…";
  try { $("updateText").textContent = await invoke("check_update"); }
  catch (e) { $("updateText").textContent = "Update check failed: " + e; }
});
$("benchBtn").addEventListener("click", async () => {
  $("benchText").textContent = "Testing (disk first, then RAM)…";
  try { $("benchText").textContent = await invoke("benchmark"); }
  catch (e) { $("benchText").textContent = "Speed test failed: " + e; }
  refreshStatus();
});

async function refreshStatus() {
  try { status = await invoke("get_status"); } catch (e) { return; }
  if (status.suggested_gb) suggestedGb = status.suggested_gb;
  const budget = (settings ? settings.cache_gb : 2) * GB;
  const pct = budget ? Math.min(100, status.pinned_bytes / budget * 100) : 0;
  $("meterRing").style.strokeDashoffset = (427 - 427 * pct / 100).toString();
  $("inRam").textContent = fmt(status.pinned_bytes);
  $("inRamSub").textContent = "of " + fmt(budget) + " budget";
  $("fileCount").textContent = status.pinned_files + " files in RAM";
  $("locked").textContent = fmt(status.locked_bytes);
  $("pinMode").textContent = status.pin_mode || "Not started";
  $("smartLine").textContent = status.smart_line ||
    "Add a drive (for example H:) or a folder to begin.";
  const state = status.paused ? "Paused"
    : status.busy ? "Loading…" : status.running ? "ON" : "Stopped";
  $("statusLine").textContent = "Status: " + state +
    (status.index_files ? ` · indexed ${status.index_files} files` : "");
  $("mainBtn").textContent = (status.running || status.paused) ? "Turn OFF" : "Turn ON";
  $("mainBtn").classList.toggle("on", !!(status.running || status.paused));
  $("pauseBtn").textContent = status.paused ? "Resume" : "Pause";
  const total = status.progress_total || 0, done = status.progress_done || 0;
  $("progressBar").style.width = total ? (done / total * 100) + "%" : "0%";
  $("progressText").textContent = status.busy && total
    ? `Loading ${done} of ${total} files…` : "Idle";
  $("learningText").textContent = (status.learning_status || "—") +
    (status.is_admin ? " (this copy runs as administrator)" : "");
  $("adminBtn").style.display = status.is_admin ? "none" : "";
  $("winCache").textContent = fmt(status.cached_ram || 0);
  if (status.total_ram) {
    maxCacheGb = Math.max(0.5, Math.floor(status.total_ram / GB / 2 * 2) / 2);
    $("cacheGb").max = maxCacheGb;
    $("ramText").textContent =
      `${fmt(status.used_ram)} used of ${fmt(status.total_ram)} · ${fmt(status.available_ram)} available`;
    $("ramBar").style.width =
      Math.min(100, status.used_ram / status.total_ram * 100) + "%";
  }
  const most = status.most_used || [];
  $("noMost").style.display = most.length ? "none" : "block";
  $("mostUsed").innerHTML = most.map((m) =>
    `<li><span class="path" title="${esc(m.path)}">${esc(m.path)}</span>
     <span class="why">${fmt(m.size)} · ${esc(m.reason)}</span></li>`).join("");
  const skipped = status.skipped_files || [];
  $("noSkipped").style.display = skipped.length ? "none" : "block";
  $("skippedFiles").innerHTML = skipped.map((s) =>
    `<li><span class="path">${esc(s)}</span></li>`).join("");
  $("log").textContent = (status.log || []).join("\n");
  if (status.last_speed_test) $("benchText").textContent = status.last_speed_test;
}

// Live graphs (Monitor)
const series = { cpu: [], ram: [], read: [], write: [] };
function draw(id, data, max) {
  const canvas = $(id), ctx = canvas.getContext("2d");
  ctx.clearRect(0, 0, canvas.width, canvas.height);
  ctx.beginPath();
  data.forEach((v, i) => {
    const x = i / Math.max(1, data.length - 1) * canvas.width;
    const y = canvas.height - Math.min(1, v / max) * (canvas.height - 4) - 2;
    i ? ctx.lineTo(x, y) : ctx.moveTo(x, y);
  });
  ctx.strokeStyle = "#2dd4bf"; ctx.lineWidth = 1.6; ctx.stroke();
}
async function refreshMetrics() {
  let m;
  try { m = await invoke("get_metrics"); } catch (e) { return; }
  const push = (arr, v) => { arr.push(v); if (arr.length > 40) arr.shift(); };
  push(series.cpu, m.cpu_percent); push(series.ram, m.ram_percent);
  push(series.read, m.disk_read_mb); push(series.write, m.disk_write_mb);
  $("cpuVal").textContent = Math.round(m.cpu_percent) + "%";
  $("ramVal").textContent = Math.round(m.ram_percent) + "%";
  $("diskReadVal").textContent = m.disk_read_mb.toFixed(1) + " MB/s";
  $("diskWriteVal").textContent = m.disk_write_mb.toFixed(1) + " MB/s";
  $("diskActiveVal").textContent = m.disk_active_percent == null
    ? "Not available" : Math.round(m.disk_active_percent) + "%";
  draw("cpuGraph", series.cpu, 100); draw("ramGraph", series.ram, 100);
  draw("diskReadGraph", series.read, Math.max(10, ...series.read));
  draw("diskWriteGraph", series.write, Math.max(10, ...series.write));
}

(async function init() {
  settings = await invoke("get_settings");
  await refreshStatus();
  renderSettings();
  try { $("autostart").checked = await window.__TAURI__.autostart.isEnabled(); }
  catch (e) { /* plugin unavailable */ }
  refreshCards();
  setInterval(refreshStatus, 2000);
  setInterval(refreshMetrics, 1500);
  setInterval(refreshCards, 15000);
})();
