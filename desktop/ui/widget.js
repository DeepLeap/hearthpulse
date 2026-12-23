// 与可 | YUKE 算力脉搏 — 352×340 极简实时算力码表前端逻辑（纯原生 Tauri v2 IPC）

const THEME_KEY = "yuke_agent_pulse_theme";
const tauriCore = window.__TAURI__?.core;
const tauriWin = window.__TAURI__?.window;
const tauriEvent = window.__TAURI__?.event;

const state = {
  collapsed: false,
  theme: localStorage.getItem(THEME_KEY) === "dark" ? "dark" : "light",
  snap: null,
};

function invoke(cmd, args) {
  if (!tauriCore) return Promise.resolve(null);
  return tauriCore.invoke(cmd, args);
}

function fmtCompact(val) {
  const n = Number(val) || 0;
  if (n <= 0) return "0";
  if (n < 1000) return String(Math.round(n));
  if (n < 1e6) return `${Number((n / 1e3).toFixed(1))}K`;
  if (n < 1e9) return `${Number((n / 1e6).toFixed(1))}M`;
  return `${Number((n / 1e9).toFixed(2))}B`;
}

function fmtUsd(val) {
  const n = Number(val) || 0;
  if (n <= 0) return "$0.00";
  if (n < 0.01) return `$${n.toFixed(4)}`;
  return `$${n.toLocaleString("en-US", { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`;
}

function shortActor(name) {
  const s = String(name || "").trim();
  if (!s) return "";
  return s.split(" · ")[0].split("（")[0].trim();
}

function applyTheme(theme) {
  state.theme = theme === "dark" ? "dark" : "light";
  try {
    localStorage.setItem(THEME_KEY, state.theme);
  } catch (_) {}
  document.documentElement.setAttribute("data-theme", state.theme);
  document.documentElement.classList.toggle("dark", state.theme === "dark");
  const m = document.querySelector('meta[name="color-scheme"]');
  if (m) m.setAttribute("content", state.theme);
  if (state.snap) renderWave(state.snap);
}

async function setCollapsed(collapsed) {
  state.collapsed = collapsed;
  const shell = document.getElementById("widget-shell");
  shell.setAttribute("data-mode", collapsed ? "collapsed" : "expanded");
  document.getElementById("view-collapsed").hidden = !collapsed;
  document.getElementById("view-expanded").hidden = collapsed;
  await invoke("set_widget_collapsed", { collapsed }).catch(() => {});
}

function renderWave(snap) {
  const svg = document.getElementById("trend-svg");
  if (!svg) return;
  const pts = snap.trend && snap.trend.length > 1 ? snap.trend : [{ tps: 0 }, { tps: 0 }];
  const W = 296;
  const H = 96;
  const padY = 8;
  const maxVal = Math.max(...pts.map((p) => Number(p.tps) || 0), 20) * 1.15;

  const coords = pts.map((p, i) => ({
    x: (i / (pts.length - 1)) * W,
    y: H - padY - ((Number(p.tps) || 0) / maxVal) * (H - padY * 2),
  }));

  let d = `M ${coords[0].x.toFixed(1)} ${coords[0].y.toFixed(1)}`;
  for (let i = 0; i < coords.length - 1; i++) {
    const c = coords[i];
    const n = coords[i + 1];
    const cx = (c.x + n.x) / 2;
    d += ` C ${cx.toFixed(1)} ${c.y.toFixed(1)}, ${cx.toFixed(1)} ${n.y.toFixed(1)}, ${n.x.toFixed(1)} ${n.y.toFixed(1)}`;
  }
  const last = coords[coords.length - 1];
  const st = getComputedStyle(document.documentElement);
  const accent = st.getPropertyValue("--w-accent").trim() || "#0F766E";
  const grid = st.getPropertyValue("--w-grid").trim() || "rgba(17,24,39,0.06)";

  svg.innerHTML = `
    <defs>
      <linearGradient id="waveGrad" x1="0" y1="0" x2="0" y2="1">
        <stop offset="0%" stop-color="${accent}" stop-opacity="0.24" />
        <stop offset="100%" stop-color="${accent}" stop-opacity="0.01" />
      </linearGradient>
    </defs>
    ${[24, 56, 88].map((y) => `<line x1="0" y1="${y}" x2="${W}" y2="${y}" stroke="${grid}" stroke-width="1" stroke-dasharray="3 4"/>`).join("")}
    <path d="${d} L ${W} ${H - padY} L 0 ${H - padY} Z" fill="url(#waveGrad)" />
    <path d="${d}" fill="none" stroke="${accent}" stroke-width="2" stroke-linecap="round" />
    <circle cx="${last.x.toFixed(1)}" cy="${last.y.toFixed(1)}" r="4" fill="${accent}" opacity="0.28" />
    <circle cx="${last.x.toFixed(1)}" cy="${last.y.toFixed(1)}" r="2.2" fill="${accent}" />
  `;
}

function render(snap) {
  state.snap = snap;
  if (document.hidden) return;

  const tps = Number(snap.aggregate_tps) || 0;
  const activeCount = Number(snap.active_count) || 0;
  const isActive = tps >= 0.05 || activeCount > 0;
  const isStalled = activeCount > 0 && (Number(snap.stalled_count) || 0) >= activeCount;
  const today = snap.today_all || {};

  const shell = document.getElementById("widget-shell");
  shell.setAttribute("data-active", String(isActive));
  shell.setAttribute("data-stalled", String(isStalled));

  const tpsText = tps >= 1000 ? `${(tps / 1000).toFixed(1)}K` : tps.toFixed(1);
  document.getElementById("w-tps-num").textContent = tpsText;
  document.getElementById("cap-tps").textContent = tpsText;

  const actor = shortActor(snap.top_active_name);
  if (isStalled) {
    document.getElementById("hdr-sub").textContent = "静默告警";
    document.getElementById("w-tps-sub").textContent = actor ? `${actor} · 静默超 3 分钟` : "存在停滞任务";
  } else if (isActive) {
    document.getElementById("hdr-sub").textContent = activeCount >= 2 ? `${activeCount} 个并行` : "运行中";
    document.getElementById("w-tps-sub").textContent =
      activeCount >= 2
        ? `主力 ${actor || "AI"} · ${activeCount} 个并行`
        : actor
          ? `主力：${actor}`
          : "全本机引擎活跃中";
  } else {
    document.getElementById("hdr-sub").textContent = "全引擎待命";
    document.getElementById("w-tps-sub").textContent = "全本机引擎实时监测";
  }

  document.getElementById("w-today-tok").textContent = fmtCompact(today.total_tokens);
  const costStr = fmtUsd(today.total_cost_usd);
  document.getElementById("w-today-cost").textContent = costStr;
  document.getElementById("cap-cost").textContent = costStr;

  renderWave(snap);
}

function bindEvents() {
  document.querySelectorAll("[data-drag-region]").forEach((el) => {
    el.addEventListener("mousedown", (e) => {
      if (e.button !== 0) return;
      if (e.target.closest("button")) return;
      tauriWin?.getCurrentWindow().startDragging().catch(() => {});
    });
  });

  document.getElementById("btn-collapse").addEventListener("click", () => setCollapsed(true));
  document.getElementById("btn-expand").addEventListener("click", () => setCollapsed(false));
  document.getElementById("btn-hide").addEventListener("click", () => invoke("hide_widget"));
  document.getElementById("btn-open-dashboard").addEventListener("click", () => invoke("open_dashboard", { view: "usage" }));
  document.getElementById("btn-cap-center").addEventListener("click", () => invoke("open_dashboard", { view: "usage" }));
  document.getElementById("btn-strip-dashboard").addEventListener("click", () => invoke("open_dashboard", { view: "usage" }));

  tauriEvent?.listen("pulse-theme", (ev) => {
    if (ev.payload === "dark" || ev.payload === "light") applyTheme(ev.payload);
  });
  tauriEvent?.listen("pulse-live", (ev) => {
    if (ev.payload && !document.hidden) render(ev.payload);
  });
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden && state.snap) render(state.snap);
  });
}

applyTheme(state.theme);
bindEvents();
if (window.lucide) window.lucide.createIcons();

invoke("get_live_snapshot").then((snap) => {
  if (snap) render(snap);
});
