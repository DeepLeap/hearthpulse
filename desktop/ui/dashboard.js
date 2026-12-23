// 与可 | YUKE 算力脉搏 — 完整用量大盘逻辑（纯原生 Tauri v2 IPC）

const THEME_KEY = "yuke_agent_pulse_theme";
const SIDEBAR_KEY = "yuke_agent_pulse_sidebar_collapsed";

const tauriCore = window.__TAURI__?.core;
const tauriEvent = window.__TAURI__?.event;

const VIEW_META = {
  usage: {
    title: "用量统计",
    icon: "bar-chart-3",
  },
  live: {
    title: "实时脉搏",
    icon: "activity",
  },
  ledger: {
    title: "请求明细",
    icon: "list-filter",
  },
  family: {
    title: "家庭组",
    icon: "users",
  },
  pricing: {
    title: "价格基准",
    icon: "tag",
  },
};

const RANGE_LABELS = {
  today: "今日用量",
  "7d": "近 7 天用量",
  "30d": "近 30 天用量",
  all: "全部历史用量",
};

const DONUT_PALETTE = [
  "#0F766E",
  "#0EA5E9",
  "#6366F1",
  "#D97706",
  "#64748B",
  "#94A3B8",
];

const DONUT_PALETTE_DARK = [
  "#2DD4BF",
  "#38BDF8",
  "#818CF8",
  "#FBBF24",
  "#94A3B8",
  "#64748B",
];

const state = {
  view: "usage",
  scope: "all",
  range: "30d",
  botId: "all",
  metric: "tokens", // 'tokens' | 'requests'
  quotaTab: "antigravity",
  quotaTabManual: false,
  wbRefreshing: false,
  theme: localStorage.getItem(THEME_KEY) === "dark" ? "dark" : "light",
  ledgerQuery: "",
  ledgerOffset: 0,
  ledgerLimit: 30,
  ledgerTotal: 0,
  summary: null,
  live: null,
  pricing: null,
  family: {
    config: null,
    overview: null,
    localDeviceId: "",
    sync: null,
    sort: "h24",
    range: "h24",
    customStart: "",
    customEnd: "",
    chartMode: "hourly",
    basis: {
      plan_label: "Ultra 20x",
      gemini_5h_usd: 370,
      gemini_weekly_usd: 1330,
      third_party_5h_usd: 12.5,
      third_party_weekly_usd: 45,
    },
    drawerState: new Map(),
    editingDeviceId: null,
    deletingDeviceId: null,
    timer: null,
    syncing: false,
  },
};

function invoke(cmd, args) {
  if (!tauriCore) return Promise.resolve(null);
  return tauriCore.invoke(cmd, args);
}

function esc(s) {
  return String(s ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

function fmtCompact(val) {
  const n = Number(val) || 0;
  if (n <= 0) return "0";
  if (n < 1000) return String(Math.round(n));
  if (n < 1e6) return `${Number((n / 1e3).toFixed(n < 100e3 ? 1 : 0))}K`;
  if (n < 1e9) return `${Number((n / 1e6).toFixed(n < 100e6 ? 2 : 1))}M`;
  return `${Number((n / 1e9).toFixed(2))}B`;
}

function fmtUsd(val) {
  const n = Number(val) || 0;
  if (n <= 0) return "$0.00";
  if (n < 0.01) return `$${n.toFixed(4)}`;
  return `$${n.toLocaleString("en-US", { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`;
}

function fmtTime(tsMs) {
  if (!tsMs) return "--";
  const d = new Date(tsMs);
  const pad = (x) => String(x).padStart(2, "0");
  return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

function fmtDur(sec) {
  const s = Math.max(0, Math.round(Number(sec) || 0));
  if (s < 60) return `${s}s`;
  return `${Math.floor(s / 60)}m${String(s % 60).padStart(2, "0")}s`;
}

// 统一 16×16 SVG 环形进度条（与原生 Usage 风格对齐）
function buildQuotaRingSvg(pct, levelClass = "") {
  const p = Math.max(0, Math.min(100, Number(pct) || 0));
  const r = 7.2;
  const circ = 2 * Math.PI * r; // ≈ 45.24
  let arc = "";
  if (p > 0) {
    const shown = Math.max(3, p);
    const offset = circ * (1 - shown / 100);
    arc = `<circle class="q-ring-fill${levelClass ? ` ${levelClass}` : ""}" cx="10" cy="10" r="${r}" fill="none" stroke-width="2.4" stroke-linecap="round" stroke-dasharray="${circ.toFixed(2)}" stroke-dashoffset="${offset.toFixed(2)}" transform="rotate(-90 10 10)"/>`;
  }
  return `<svg class="q-ring-svg" viewBox="0 0 20 20" width="16" height="16" aria-hidden="true"><circle class="q-ring-track" cx="10" cy="10" r="${r}" fill="none" stroke-width="2.4"/>${arc}</svg>`;
}

// 紧凑环形行百分比文案（始终 <= 5 字符，避免折行）
function fmtUltraRingPct(pct) {
  const p = Number(pct) || 0;
  if (p <= 0) return "0%";
  if (p < 0.1) return "<0.1%";
  if (p < 100) return `${p.toFixed(1)}%`;
  return `${Math.round(p)}%`;
}

// 精简官方重置倒计时文案，完整原文留在 title 中
function fmtCompactReset(label) {
  const s = String(label || "").trim();
  if (!s) return "";
  if (s === "即将重置" || s === "已到重置窗口") return "即将重置";
  const mDay = s.match(/(\d+)\s*天(?:\s*(\d+)\s*小时)?/);
  if (mDay) {
    const d = Number(mDay[1]);
    const h = mDay[2] != null ? Number(mDay[2]) : 0;
    return h > 0 ? `${d}天${h}时` : `${d}天`;
  }
  const mHr = s.match(/(\d+)\s*小时(?:\s*(\d+)\s*分)?/);
  if (mHr) {
    const h = Number(mHr[1]);
    const m = mHr[2] != null ? Number(mHr[2]) : 0;
    return m > 0 ? `${h}时${m}分` : `${h}时`;
  }
  const mMin = s.match(/(\d+)\s*分钟?/);
  if (mMin) return `${Number(mMin[1])}分`;
  return s.replace(/后重置$/, "");
}

let toastTimer = null;
function showToast(msg) {
  const el = document.getElementById("toast-banner");
  if (!el) return;
  el.textContent = msg;
  el.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => {
    el.hidden = true;
  }, 3200);
}

function applyTheme(theme, broadcast = false) {
  state.theme = theme === "dark" ? "dark" : "light";
  try {
    localStorage.setItem(THEME_KEY, state.theme);
  } catch (_) {}
  document.documentElement.setAttribute("data-theme", state.theme);
  document.documentElement.classList.toggle("dark", state.theme === "dark");
  const m = document.querySelector('meta[name="color-scheme"]');
  if (m) m.setAttribute("content", state.theme);
  if (broadcast) invoke("sync_theme", { theme: state.theme }).catch(() => {});
  if (state.summary) {
    renderDonut(state.summary);
    renderBarChart(state.summary);
  }
  if (state.family.overview) {
    renderFamilyChart();
  }
}

function switchView(view) {
  if (!VIEW_META[view]) return;
  state.view = view;
  const meta = VIEW_META[view];
  const titleEl = document.getElementById("page-title");
  titleEl.innerHTML = `<i data-lucide="${meta.icon}"></i><span>${esc(meta.title)}</span>`;

  document.querySelectorAll(".yuke-wb-nav-item[data-view]").forEach((btn) => {
    btn.classList.toggle("is-active", btn.dataset.view === view);
  });

  document.getElementById("view-usage").hidden = view !== "usage";
  document.getElementById("view-live").hidden = view !== "live";
  document.getElementById("view-ledger").hidden = view !== "ledger";
  document.getElementById("view-family").hidden = view !== "family";
  document.getElementById("view-pricing").hidden = view !== "pricing";

  // 顶部口径与时间范围仅在用量统计/请求明细显示，家庭组专属动作仅在家庭组视图显示
  const showFilter = view === "usage" || view === "ledger";
  const scopeGroup = document.getElementById("scope-group");
  if (scopeGroup) scopeGroup.hidden = !showFilter;
  document.getElementById("range-group").hidden = !showFilter;
  const famActions = document.getElementById("family-header-actions");
  if (famActions) famActions.hidden = view !== "family";

  if (window.lucide) window.lucide.createIcons();

  if (view !== "family") {
    stopFamilyPolling();
  }

  if (view === "usage") loadUsage();
  if (view === "ledger") loadLedger();
  if (view === "family") {
    loadFamilyOverview(true);
    startFamilyPolling();
  }
  if (view === "pricing") loadPricing();
  if (view === "live" && state.live) renderLive(state.live);
}

async function loadUsage(force = false) {
  const data = await invoke("get_usage_summary", {
    scope: state.scope,
    range: state.range,
    botId: state.botId,
    force,
  }).catch((e) => {
    showToast(`加载用量失败：${e}`);
    return null;
  });
  if (!data) return;
  state.summary = data;
  syncBotOptions(data.bots || []);
  renderUsage(data);
}

function syncBotOptions(bots) {
  const sel = document.getElementById("bot-select");
  if (!sel) return;
  const current = state.botId;
  const opts = [`<option value="all">全部智能体（${bots.length}）</option>`];
  for (const b of bots) {
    opts.push(`<option value="${esc(b.id)}">${esc(b.name)} · ${esc(b.engine)}</option>`);
  }
  sel.innerHTML = opts.join("");
  sel.value = bots.some((b) => b.id === current) ? current : "all";
}

function fmtCredits(val) {
  const n = Number(val) || 0;
  if (n <= 0) return "0";
  if (n >= 1000) {
    return Math.round(n).toLocaleString("en-US");
  }
  return n % 1 === 0 ? String(n) : n.toFixed(1);
}

function shortAccountName(name) {
  const s = String(name || "").trim();
  if (!s) return "--";
  const at = s.indexOf("@");
  const base = at > 0 ? s.slice(0, at) : s;
  return base.length > 10 ? `${base.slice(0, 9)}…` : base;
}

function setQuotaTab(tab, manual = false) {
  const next = tab === "workbuddy" ? "workbuddy" : tab === "codex" ? "codex" : "antigravity";
  state.quotaTab = next;
  if (manual) state.quotaTabManual = true;
  document.querySelectorAll("[data-qtab]").forEach((btn) => {
    const active = btn.dataset.qtab === next;
    btn.classList.toggle("is-active", active);
    btn.setAttribute("aria-selected", active ? "true" : "false");
  });
  const agBody = document.getElementById("ag-quota-body");
  const cxBody = document.getElementById("cx-quota-body");
  const wbBody = document.getElementById("wb-quota-body");
  const agTier = document.getElementById("ag-quota-tier");
  const cxTier = document.getElementById("cx-quota-tier");
  const wbTag = document.getElementById("wb-status-tag");
  const wbActions = document.getElementById("wb-head-actions");
  if (agBody) agBody.hidden = next !== "antigravity";
  if (cxBody) cxBody.hidden = next !== "codex";
  if (wbBody) wbBody.hidden = next !== "workbuddy";
  if (agTier) {
    const hasTier = Boolean(agTier.textContent.trim());
    agTier.hidden = next !== "antigravity" || !hasTier;
  }
  if (cxTier) {
    const hasTier = Boolean(cxTier.textContent.trim());
    cxTier.hidden = next !== "codex" || !hasTier;
  }
  if (wbTag) {
    const hasTag = Boolean(wbTag.textContent.trim());
    wbTag.hidden = next !== "workbuddy" || !hasTag;
  }
  if (wbActions) wbActions.hidden = next !== "workbuddy";
}

function renderUsage(data) {
  const t = data.totals;
  document.getElementById("u-total-tokens").textContent = fmtCompact(t.total_tokens);
  document.getElementById("u-breakdown").textContent =
    `输入 ${fmtCompact(t.input_tokens)} · 缓存 ${fmtCompact(t.cached_tokens)} · 输出 ${fmtCompact(t.output_tokens)}`;

  const heroCost = document.getElementById("u-hero-cost");
  if (heroCost) heroCost.textContent = fmtUsd(t.total_cost_usd);
  document.getElementById("u-request-count").textContent = `${(t.request_count || 0).toLocaleString("en-US")} 次`;
  document.getElementById("u-avg-per-req").textContent = `均 ${fmtCompact(t.avg_tokens_per_request)}/次`;
  const hitPct = (t.cache_hit_rate || 0) * (t.cache_hit_rate <= 1 ? 100 : 1);
  document.getElementById("u-cache-rate").textContent = `${hitPct.toFixed(1)}%`;
  document.getElementById("u-cache-bar").style.width = `${Math.min(100, Math.max(0, hitPct)).toFixed(1)}%`;

  renderBarChart(data);
  renderDonut(data);
  renderAntigravityQuota(data.antigravity_quota);
  renderCodexQuota(data.codex_quota);
  renderWorkBuddyQuota(data.workbuddy_quota);
  if (!state.quotaTabManual && !data.antigravity_quota?.available) {
    if (data.codex_quota?.available) {
      setQuotaTab("codex", false);
    } else if (data.workbuddy_quota?.available) {
      setQuotaTab("workbuddy", false);
    } else {
      setQuotaTab(state.quotaTab, false);
    }
  } else {
    setQuotaTab(state.quotaTab, false);
  }
}

function renderAntigravityQuota(q) {
  const tierEl = document.getElementById("ag-quota-tier");
  const bodyEl = document.getElementById("ag-quota-body");
  if (!tierEl || !bodyEl) return;

  const tierText = q?.tier ? q.tier : "";
  tierEl.textContent = tierText;
  tierEl.hidden = state.quotaTab !== "antigravity" || !tierText;

  const groups = Array.isArray(q?.groups) ? q.groups : [];
  if (!q?.available || groups.length === 0) {
    bodyEl.innerHTML = `<span class="stat-sub">等待读取额度</span>`;
    return;
  }

  // 按模型组分组（Gemini 在前、Claude / GPT 在后），组内周额度优先、5h 其次，完整呈现全部 4 项
  const orderedGroups = [...groups].sort((a, b) => {
    const rank = (g) => {
      const k = `${g.key || ""} ${g.display_name || ""}`.toLowerCase();
      if (k.includes("gemini")) return 0;
      if (k.includes("claude") || k.includes("gpt") || k.includes("3p")) return 1;
      return 2;
    };
    return rank(a) - rank(b);
  });

  const groupHtml = orderedGroups
    .map((g) => {
      const gKey = `${g.key || ""} ${g.display_name || ""}`.toLowerCase();
      const gName = gKey.includes("gemini")
        ? "Gemini"
        : gKey.includes("claude") || gKey.includes("gpt") || gKey.includes("3p")
          ? "Claude / GPT"
          : g.display_name || g.key || "模型组";
      const ws = [...(g.windows || [])].sort((a, b) => {
        const wRank = (w) => {
          const s = `${w.id || ""} ${w.label || ""}`.toLowerCase();
          if (s.includes("week") || s.includes("周")) return 0;
          if (s.includes("5h") || s.includes("5 小时") || s.includes("5小时")) return 1;
          return 2;
        };
        return wRank(a) - wRank(b);
      });
      if (!ws.length) return "";
      const rowsHtml = ws
        .map((w) => {
          const rawLabel = String(w.label || w.id || "");
          const low = `${w.id || ""} ${rawLabel}`.toLowerCase();
          const shortLabel =
            low.includes("week") || low.includes("周")
              ? "周额度"
              : low.includes("5h") || low.includes("5 小时") || low.includes("5小时")
                ? "5h 额度"
                : rawLabel || "额度";
          const pct = Math.max(0, Math.min(100, Number(w.remaining_pct) || 0));
          const pctInt = Math.round(pct);
          const cls = pctInt <= 0 ? "is-empty" : pctInt <= 15 ? "is-low" : "";
          const fullReset = String(w.reset_label || "").trim();
          const shortReset = fmtCompactReset(fullReset);
          const tip = fullReset ? `${gName} · ${shortLabel}：剩 ${pctInt}%（${fullReset}）` : `${gName} · ${shortLabel}：剩 ${pctInt}%`;
          return `
            <div class="quota-ring-row" title="${esc(tip)}">
              <div class="quota-ring-meta">
                <span class="quota-ring-label">${esc(shortLabel)}</span>
                ${shortReset ? `<span class="quota-ring-sub tabular">${esc(shortReset)}</span>` : ""}
              </div>
              <span class="quota-ring-val-wrap tabular">
                <span class="quota-ring-pct${cls ? ` ${cls}` : ""}">${pctInt}%</span>
                ${buildQuotaRingSvg(pct, cls)}
              </span>
            </div>`;
        })
        .join("");
      return `
        <div class="quota-ring-group">
          <div class="quota-ring-head"><span>${esc(gName)}</span></div>
          ${rowsHtml}
        </div>`;
    })
    .filter(Boolean)
    .join("");

  bodyEl.innerHTML = groupHtml
    ? `<div class="quota-ring-grid">${groupHtml}</div>`
    : `<span class="stat-sub">等待读取额度</span>`;
}

function renderCodexQuota(cx) {
  const tierEl = document.getElementById("cx-quota-tier");
  const bodyEl = document.getElementById("cx-quota-body");
  if (!tierEl || !bodyEl) return;

  const active = cx?.active || null;
  const accounts = Array.isArray(cx?.accounts) ? cx.accounts : [];
  const tierText = cx?.available && cx?.plan_label ? cx.plan_label : "";
  tierEl.textContent = tierText;
  tierEl.title = cx?.source_note || "";
  tierEl.hidden = state.quotaTab !== "codex" || !tierText;

  if (!cx?.available || !active) {
    bodyEl.innerHTML = `<span class="stat-sub">${esc(cx?.source_note || "暂未读取到 Codex 本地额度")}</span>`;
    return;
  }

  // 左列：当前活跃账号的订阅窗口（周额度在前，5h 额度在后，与 Antigravity 对齐）
  const winList = [];
  if (active.secondary) winList.push(active.secondary);
  if (active.primary) winList.push(active.primary);

  const winRowsHtml = winList.length
    ? winList
        .map((w) => {
          const pct = Math.max(0, Math.min(100, Number(w.remaining_pct) || 0));
          const pctInt = Math.round(pct);
          const cls = w.stale ? "" : pctInt <= 0 ? "is-empty" : pctInt <= 15 ? "is-low" : "";
          const fullReset = String(w.reset_label || "").trim();
          const shortReset = w.stale ? "已到重置窗口" : fmtCompactReset(fullReset);
          const tip = w.stale
            ? `${active.plan_label} · ${w.label}：上次快照剩 ${pctInt}%（已过重置窗口，新发一次对话自动更新）`
            : fullReset
              ? `${active.plan_label} · ${w.label}：剩 ${pctInt}%（${fullReset}）`
              : `${active.plan_label} · ${w.label}：剩 ${pctInt}%`;
          return `
            <div class="quota-ring-row" title="${esc(tip)}">
              <div class="quota-ring-meta">
                <span class="quota-ring-label">${esc(w.label)}</span>
                ${shortReset ? `<span class="quota-ring-sub tabular">${esc(shortReset)}</span>` : ""}
              </div>
              <span class="quota-ring-val-wrap tabular">
                <span class="quota-ring-pct${cls ? ` ${cls}` : ""}">${pctInt}%</span>
                ${buildQuotaRingSvg(pct, cls)}
              </span>
            </div>`;
        })
        .join("")
    : `<div class="quota-ring-row"><span class="stat-sub">暂无窗口快照</span></div>`;

  // 右列：Credits 额外点数 + 同步时间/多账号摘要
  const creditsVal = active.unlimited
    ? "无限"
    : active.credits_balance != null
      ? fmtCredits(active.credits_balance)
      : active.has_credits
        ? "已开通"
        : "--";
  const creditsSub = active.unlimited
    ? "不限额"
    : active.has_credits || (active.credits_balance != null && active.credits_balance > 0)
      ? "额外点数"
      : "未开通";

  const otherAcc = accounts.length > 1 ? accounts[1] : null;
  let secondRowHtml = "";
  if (otherAcc) {
    const oSec = otherAcc.secondary ? `${Math.round(otherAcc.secondary.remaining_pct)}%` : "--";
    const oPri = otherAcc.primary ? `${Math.round(otherAcc.primary.remaining_pct)}%` : "--";
    secondRowHtml = `
      <div class="quota-ring-row">
        <div class="quota-ring-meta">
          <span class="quota-ring-label">另一号 · ${esc(otherAcc.plan_label)}</span>
          <span class="quota-ring-sub tabular">${esc(otherAcc.observed_label || otherAcc.short_id)}</span>
        </div>
        <span class="quota-ring-val-wrap tabular">
          <span class="quota-ring-pct" title="周额度 ${esc(oSec)} · 5h 额度 ${esc(oPri)}">周 ${esc(oSec)}</span>
        </span>
      </div>`;
  } else {
    secondRowHtml = `
      <div class="quota-ring-row">
        <div class="quota-ring-meta">
          <span class="quota-ring-label">最近同步</span>
          <span class="quota-ring-sub">本地会话日志</span>
        </div>
        <span class="quota-ring-val-wrap tabular">
          <span class="quota-ring-pct">${esc(active.observed_label || "--")}</span>
        </span>
      </div>`;
  }

  const allAccTips = accounts.map((a) => {
    const mark = a.is_active ? "（当前）" : "";
    const p5 = a.primary ? `5h 剩 ${Math.round(a.primary.remaining_pct)}%` : "";
    const p7 = a.secondary ? `周剩 ${Math.round(a.secondary.remaining_pct)}%` : "";
    const cr = a.credits_balance != null ? `Credits ${fmtCredits(a.credits_balance)}` : "";
    const parts = [p5, p7, cr, a.observed_label].filter(Boolean).join(" · ");
    return `${a.plan_label} ${a.short_id}${mark}：${parts}`;
  });
  const rightTip = [cx.source_note || "Codex 本地额度", ...allAccTips].join("\n");

  bodyEl.innerHTML = `
    <div class="quota-ring-grid">
      <div class="quota-ring-group" title="${esc(cx.source_note || "")}">
        <div class="quota-ring-head">
          <span>${esc(active.plan_label || "Codex")} 窗口</span>
          <span class="quota-ring-usd tabular">${esc(active.observed_label || "")}</span>
        </div>
        ${winRowsHtml}
      </div>
      <div class="quota-ring-group" title="${esc(rightTip)}">
        <div class="quota-ring-head">
          <span>点数与账号</span>
          <span class="quota-ring-usd tabular">${accounts.length} 账号</span>
        </div>
        <div class="quota-ring-row">
          <div class="quota-ring-meta">
            <span class="quota-ring-label">Credits</span>
            <span class="quota-ring-sub">${esc(creditsSub)}</span>
          </div>
          <span class="quota-ring-val-wrap tabular">
            <span class="quota-ring-pct">${esc(creditsVal)}</span>
          </span>
        </div>
        ${secondRowHtml}
      </div>
    </div>`;
}

function renderWorkBuddyQuota(wb) {
  const tagEl = document.getElementById("wb-status-tag");
  const bodyEl = document.getElementById("wb-quota-body");
  if (!tagEl || !bodyEl) return;

  const anyLive = Array.isArray(wb?.regions) && wb.regions.some((r) => r.live_overlaid);
  const tagText = !wb?.available
    ? (wb?.plugin_installed ? "待刷新" : "")
    : anyLive
      ? "CLI 实时"
      : wb?.host_running
        ? "DSH 在线"
        : "本地缓存";
  tagEl.textContent = tagText;
  tagEl.hidden = state.quotaTab !== "workbuddy" || !tagText;

  const regions = Array.isArray(wb?.regions) ? wb.regions : [];
  if (!wb?.available || regions.length === 0) {
    bodyEl.innerHTML = `<span class="stat-sub">${esc(wb?.source_note || "未检测到 WorkBuddy 账号池缓存")}</span>`;
    renderWorkBuddyDetailDialog(wb);
    return;
  }

  const groupHtml = regions
    .map((r) => {
      const pct = Math.max(0, Math.min(100, Number(r.remaining_pct) || 0));
      const cls = pct <= 0 ? "is-empty" : pct <= 15 ? "is-low" : "";
      const totalStr = fmtCredits(r.total_credits);
      const activeNameShort = shortAccountName(r.active_account_name);
      const activeCreditsStr = fmtCredits(r.active_account_credits);
      const subExpiry = r.expiring_soon > 0
        ? `近7天到期 ${fmtCredits(r.expiring_soon)}`
        : r.nearest_expiry_label
          ? r.nearest_expiry_label.replace(/后到期$/, "到期")
          : "账号池余额";
      const accLines = (r.accounts || []).map((a) => {
        const mark = a.is_active ? "（当前）" : "";
        const exp = a.nearest_expiry_label ? ` · ${a.nearest_expiry_label}` : "";
        return `${a.display_name}${mark}：${fmtCredits(a.credits_total)} 积分${exp}`;
      });
      const tip = [`${r.label} · 共 ${r.account_count} 个账号（合计 ${totalStr} 积分）`, ...accLines].join("\n");
      return `
        <div class="quota-ring-group" title="${esc(tip)}">
          <div class="quota-ring-head">
            <span>${esc(r.label)}</span>
            <span class="quota-ring-usd tabular">${r.account_count} 账号</span>
          </div>
          <div class="quota-ring-row">
            <div class="quota-ring-meta">
              <span class="quota-ring-label">总余量</span>
              <span class="quota-ring-sub tabular">${esc(subExpiry)}</span>
            </div>
            <span class="quota-ring-val-wrap tabular">
              <span class="quota-ring-pct${cls ? ` ${cls}` : ""}">${esc(totalStr)}</span>
              ${buildQuotaRingSvg(pct, cls)}
            </span>
          </div>
          <div class="quota-ring-row">
            <div class="quota-ring-meta">
              <span class="quota-ring-label">当前号</span>
              <span class="quota-ring-sub" title="${esc(r.active_account_name || "")}">${esc(activeNameShort)}</span>
            </div>
            <span class="quota-ring-val-wrap tabular">
              <span class="quota-ring-pct">${esc(activeCreditsStr)}</span>
            </span>
          </div>
        </div>`;
    })
    .join("");

  bodyEl.innerHTML = `<div class="quota-ring-grid">${groupHtml}</div>`;
  renderWorkBuddyDetailDialog(wb);
}

function renderWorkBuddyDetailDialog(wb) {
  const dlg = document.getElementById("wb-detail-dialog");
  if (!dlg) return;
  const pluginPill = document.getElementById("wb-dlg-plugin-pill");
  const hostPill = document.getElementById("wb-dlg-host-pill");
  const noteEl = document.getElementById("wb-dlg-source-note");
  const errEl = document.getElementById("wb-dlg-error");
  const contentEl = document.getElementById("wb-detail-content");

  if (pluginPill) {
    pluginPill.textContent = wb?.plugin_version ? `插件 v${wb.plugin_version}` : (wb?.plugin_installed ? "插件已安装" : "未检测到插件");
  }
  if (hostPill) {
    hostPill.textContent = wb?.host_running ? "DSH 运行中" : "DSH 未运行";
    hostPill.classList.toggle("is-online", Boolean(wb?.host_running));
  }
  if (noteEl) {
    noteEl.textContent = wb?.source_note || "默认纯本地只读账号池缓存";
  }
  if (errEl) {
    const errText = String(wb?.live_error || "").trim();
    errEl.textContent = errText ? `部分区域实时查询提示：${errText}（已保留本地缓存数据）` : "";
    errEl.hidden = !errText;
  }
  if (!contentEl) return;

  const regions = Array.isArray(wb?.regions) ? wb.regions : [];
  if (!regions.length) {
    contentEl.innerHTML = `<div class="wb-empty-box">${esc(wb?.source_note || "尚未检测到 WorkBuddy 国内外账号池缓存")}</div>`;
    return;
  }

  contentEl.innerHTML = regions
    .map((r) => {
      const accountsHtml = (r.accounts || [])
        .map((a) => {
          const pkgRows = (a.packages || [])
            .map((p) => {
              const cls = p.expiring_soon ? " is-soon" : "";
              const sizeStr = p.size > 0 ? ` / ${fmtCredits(p.size)}` : "";
              return `
                <div class="wb-pkg-row${cls}">
                  <span class="wb-pkg-name" title="${esc(p.package_name)}">${esc(p.package_name)}</span>
                  <span class="wb-pkg-exp">${esc(p.expiry_label || (p.monthly ? "月度包" : "--"))}</span>
                  <span class="wb-pkg-val tabular">${esc(fmtCredits(p.remain))}${esc(sizeStr)}</span>
                </div>`;
            })
            .join("");
          const badges = [
            a.is_active ? `<span class="wb-acc-tag is-active">当前轮换</span>` : "",
            a.live_overlaid ? `<span class="wb-acc-tag is-live">CLI 已校准</span>` : "",
            a.probe_outcome === "ok" ? `<span class="wb-acc-tag">探测正常</span>` : "",
            a.expiring_soon > 0 ? `<span class="wb-acc-tag is-warn">近7天到期 ${esc(fmtCredits(a.expiring_soon))}</span>` : "",
          ].filter(Boolean).join("");
          return `
            <div class="wb-acc-card${a.is_active ? " is-active" : ""}">
              <div class="wb-acc-head">
                <div class="wb-acc-title-wrap">
                  <strong class="wb-acc-name" title="${esc(a.display_name)}">${esc(a.display_name)}</strong>
                  <div class="wb-acc-tags">${badges}</div>
                </div>
                <div class="wb-acc-total tabular">
                  <strong>${esc(fmtCredits(a.credits_total))}</strong>
                  <span>积分</span>
                </div>
              </div>
              ${pkgRows ? `<div class="wb-pkg-list">${pkgRows}</div>` : `<div class="wb-pkg-empty">暂无积分包拆分明细（仅展示总额）</div>`}
            </div>`;
        })
        .join("");
      const rErr = r.live_error ? `<span class="wb-region-err" title="${esc(r.live_error)}">实时查询失败，显示缓存</span>` : "";
      return `
        <section class="wb-region-section">
          <div class="wb-region-head">
            <div class="wb-region-title">
              <strong>${esc(r.label)}</strong>
              <span class="wb-region-count tabular">${r.account_count} 个账号</span>
              ${rErr}
            </div>
            <div class="wb-region-sum tabular">合计 <strong>${esc(fmtCredits(r.total_credits))}</strong> 积分</div>
          </div>
          <div class="wb-acc-list">${accountsHtml}</div>
        </section>`;
    })
    .join("");
}

async function triggerWorkBuddyLiveRefresh() {
  if (state.wbRefreshing) return;
  state.wbRefreshing = true;
  const iconBtn = document.getElementById("btn-wb-live-refresh");
  const dlgBtn = document.getElementById("btn-wb-dialog-refresh");
  iconBtn?.classList.add("is-spinning");
  if (iconBtn) iconBtn.disabled = true;
  dlgBtn?.classList.add("is-spinning");
  if (dlgBtn) dlgBtn.disabled = true;
  try {
    const wb = await invoke("refresh_workbuddy_quota");
    if (wb) {
      if (state.summary) state.summary.workbuddy_quota = wb;
      renderWorkBuddyQuota(wb);
      if (wb.live_error) {
        showToast(`已部分校准：${wb.live_error}`);
      } else {
        showToast("已通过 WorkBuddy 插件 CLI 实时校准活跃账号余额");
      }
    }
  } catch (err) {
    showToast(`实时校准失败（已保留本地缓存）：${err}`);
  } finally {
    state.wbRefreshing = false;
    iconBtn?.classList.remove("is-spinning");
    if (iconBtn) iconBtn.disabled = false;
    dlgBtn?.classList.remove("is-spinning");
    if (dlgBtn) dlgBtn.disabled = false;
  }
}

function renderBarChart(data) {
  const svg = document.getElementById("bar-chart-svg");
  const tooltip = document.getElementById("bar-tooltip");
  const series = data.series || [];
  const W = 960;
  const H = 162;
  const padL = 52;
  const padR = 14;
  const padT = 16;
  const padB = 28;
  const plotW = W - padL - padR;
  const plotH = H - padT - padB;

  if (!series.length) {
    svg.innerHTML = `<text x="${W / 2}" y="${H / 2}" text-anchor="middle" class="chart-axis-text">当前筛选范围内暂无用量记录</text>`;
    return;
  }

  const values = series.map((p) => (state.metric === "requests" ? p.requests : p.total_tokens));
  const maxVal = Math.max(1, ...values);
  const midVal = maxVal / 2;
  const fmtAxis = (v) => (state.metric === "requests" ? `${Math.round(v)}` : fmtCompact(v));

  let html = "";
  for (const [ratio, val] of [[0, maxVal], [0.5, midVal], [1, 0]]) {
    const y = padT + plotH * ratio;
    html += `<line class="chart-grid-line" x1="${padL}" y1="${y.toFixed(1)}" x2="${W - padR}" y2="${y.toFixed(1)}"></line>`;
    html += `<text class="chart-axis-text" x="${padL - 8}" y="${(y + 4).toFixed(1)}" text-anchor="end">${esc(fmtAxis(val))}</text>`;
  }

  const n = series.length;
  const step = plotW / n;
  const barW = Math.min(28, Math.max(4, step * 0.62));
  const labelStride = Math.max(1, Math.ceil(n / 7));

  series.forEach((p, idx) => {
    const v = values[idx];
    const h = v > 0 ? Math.max(3, (v / maxVal) * plotH) : 0;
    const x = padL + idx * step + (step - barW) / 2;
    const y = padT + plotH - h;
    if (h > 0) {
      html += `<rect class="bar-rect" data-idx="${idx}" x="${x.toFixed(1)}" y="${y.toFixed(1)}" width="${barW.toFixed(1)}" height="${h.toFixed(1)}" rx="3"></rect>`;
    } else {
      html += `<rect fill="transparent" data-idx="${idx}" x="${x.toFixed(1)}" y="${padT}" width="${barW.toFixed(1)}" height="${plotH}"></rect>`;
    }
    if (idx === 0 || idx === n - 1 || idx % labelStride === 0) {
      const cx = padL + idx * step + step / 2;
      html += `<text class="chart-axis-text" x="${cx.toFixed(1)}" y="${H - 8}" text-anchor="middle">${esc(p.label)}</text>`;
    }
  });

  svg.innerHTML = html;
  const wrap = document.getElementById("bar-chart-wrap");

  svg.querySelectorAll("[data-idx]").forEach((el) => {
    el.addEventListener("mouseenter", (ev) => {
      const idx = Number(el.dataset.idx);
      const p = series[idx];
      if (!p) return;
      tooltip.innerHTML = `
        <strong>${esc(p.key)}</strong>
        <div class="chart-tooltip-row"><span>总 Token</span><span class="tabular">${fmtCompact(p.total_tokens)}</span></div>
        <div class="chart-tooltip-row"><span>输入 / 缓存 / 输出</span><span class="tabular">${fmtCompact(p.input_tokens)} / ${fmtCompact(p.cached_tokens)} / ${fmtCompact(p.output_tokens)}</span></div>
        <div class="chart-tooltip-row"><span>请求数</span><span class="tabular">${p.requests} 次</span></div>
        <div class="chart-tooltip-row"><span>等效账单</span><span class="tabular">${fmtUsd(p.cost_usd)}</span></div>`;
      tooltip.hidden = false;
      positionTooltip(ev, wrap, tooltip);
    });
    el.addEventListener("mousemove", (ev) => positionTooltip(ev, wrap, tooltip));
    el.addEventListener("mouseleave", () => {
      tooltip.hidden = true;
    });
  });
}

function positionTooltip(ev, wrap, tip) {
  const r = wrap.getBoundingClientRect();
  let x = ev.clientX - r.left + 12;
  let y = ev.clientY - r.top - 12;
  if (x + 210 > r.width) x = Math.max(8, ev.clientX - r.left - 210);
  if (y + 110 > r.height) y = Math.max(8, r.height - 115);
  tip.style.left = `${x}px`;
  tip.style.top = `${Math.max(4, y)}px`;
}

function renderDonut(data) {
  const svg = document.getElementById("donut-svg");
  const legend = document.getElementById("donut-legend");
  const models = data.models || [];
  const totalCost = data.totals?.total_cost_usd || 0;
  document.getElementById("donut-center-cost").textContent = fmtUsd(totalCost);

  const palette = state.theme === "dark" ? DONUT_PALETTE_DARK : DONUT_PALETTE;
  const cx = 90;
  const cy = 90;
  const r = 68;
  const circ = 2 * Math.PI * r;

  if (!models.length || totalCost <= 0) {
    svg.innerHTML = `<circle cx="${cx}" cy="${cy}" r="${r}" fill="none" stroke="var(--yuke-border)" stroke-width="18"></circle>`;
    legend.innerHTML = `<li><div class="legend-body"><div class="legend-name">暂无已计费模型</div><div class="legend-meta">当前筛选范围内费用为 $0.00</div></div></li>`;
  } else {
    const top = models.slice(0, 5);
    const rest = models.slice(5);
    const slices = [...top];
    if (rest.length > 0) {
      const restCost = rest.reduce((acc, m) => acc + (m.cost_usd || 0), 0);
      const restTokens = rest.reduce((acc, m) => acc + (m.total_tokens || 0), 0);
      slices.push({
        model: `其他 · ${rest.length} 款`,
        cost_usd: restCost,
        total_tokens: restTokens,
        share: totalCost > 0 ? restCost / totalCost : 0,
      });
    }

    let offset = 0;
    const rings = slices.map((s, idx) => {
      const frac = totalCost > 0 ? Math.max(0, s.cost_usd / totalCost) : 0;
      const len = Math.max(0, frac * circ - 2);
      const color = palette[idx % palette.length];
      const seg = `<circle cx="${cx}" cy="${cy}" r="${r}" fill="none" stroke="${color}" stroke-width="18" stroke-dasharray="${len.toFixed(2)} ${(circ - len).toFixed(2)}" stroke-dashoffset="${(-offset).toFixed(2)}" transform="rotate(-90 ${cx} ${cy})"></circle>`;
      offset += frac * circ;
      return seg;
    });
    svg.innerHTML = rings.join("");

    legend.innerHTML = slices
      .map((s, idx) => {
        const color = palette[idx % palette.length];
        return `
          <li>
            <span class="legend-swatch" style="background:${color}"></span>
            <div class="legend-body">
              <div class="legend-name" title="${esc(s.model)}">${esc(s.model)}</div>
              <div class="legend-meta tabular">${fmtUsd(s.cost_usd)} · ${Math.round(((s.share || 0) <= 1 ? (s.share || 0) * 100 : (s.share || 0)))}%</div>
            </div>
          </li>`;
      })
      .join("");
  }

  const unpriced = data.unpriced_models || [];
  const banner = document.getElementById("unpriced-banner");
  if (unpriced.length > 0) {
    document.getElementById("unpriced-text").textContent =
      `发现 ${unpriced.length} 款未定价模型（${unpriced.slice(0, 2).join("、")}），补录单价后自动计入账单`;
    banner.hidden = false;
  } else {
    banner.hidden = true;
  }
}

function renderBotRank(items) {
  const list = document.getElementById("bot-rank-list");
  if (!items.length) {
    list.innerHTML = `<div class="stat-sub">暂无消耗分布</div>`;
    return;
  }
  const top = items.slice(0, 4);
  const maxTok = Math.max(1, ...top.map((x) => x.total_tokens || 0));
  list.innerHTML = top
    .map((b) => {
      const pct = Math.max(4, Math.round(((b.total_tokens || 0) / maxTok) * 100));
      return `
        <div class="bot-rank-item">
          <div class="bot-rank-top">
            <span class="bot-rank-name" title="${esc(b.bot_name)}">${esc(b.bot_name)}</span>
            <span class="bot-rank-val tabular">${fmtCompact(b.total_tokens)} · ${fmtUsd(b.cost_usd)}</span>
          </div>
          <div class="bot-rank-bar"><div class="bot-rank-bar-fill" style="width:${pct}%"></div></div>
        </div>`;
    })
    .join("");
}

function renderLive(snap) {
  state.live = snap;
  const active = snap.active_count || 0;
  const stalled = snap.stalled_count || 0;

  const teamStalled = active > 0 && stalled >= active;

  // 侧栏与顶部状态胶囊
  const badge = document.getElementById("nav-active-badge");
  badge.hidden = active <= 0;
  badge.textContent = String(active);

  const pill = document.getElementById("live-status-pill");
  const isLive = (snap.aggregate_tps || 0) >= 0.05 || active > 0;
  pill.classList.toggle("is-live", isLive && !teamStalled);
  pill.classList.toggle("is-stalled", teamStalled);
  document.getElementById("pill-text").textContent = `${(snap.aggregate_tps || 0).toFixed(1)} tok/s`;

  if (state.view !== "live") return;

  const today = state.scope === "tarobird" ? snap.today_tarobird : snap.today_all;
  document.getElementById("l-agg-tps").textContent = snap.aggregate_tps.toFixed(1);
  document.getElementById("l-sync-time").textContent = `更新于 ${fmtTime(snap.ts).slice(-8)}`;
  document.getElementById("l-active-count").textContent = `${active} / ${snap.online_bots}`;
  document.getElementById("l-stall-note").textContent = stalled > 0
    ? `${stalled} 个停滞超 3 分钟`
    : `共 ${snap.total_bots} 个 · 正常`;
  document.getElementById("l-today-tokens").textContent = fmtCompact(today.total_tokens);
  document.getElementById("l-today-reqs").textContent = `${today.request_count || 0} 次请求`;
  document.getElementById("l-today-cost").textContent = fmtUsd(today.total_cost_usd);
  const todayHit = (today.cache_hit_rate || 0) * ((today.cache_hit_rate || 0) <= 1 ? 100 : 1);
  document.getElementById("l-today-cache").textContent = `缓存命中 ${todayHit.toFixed(1)}%`;

  const grid = document.getElementById("live-bots-grid");
  const bots = snap.bots || [];
  if (!bots.length) {
    grid.innerHTML = `<article class="yuke-card"><div class="stat-sub">尚未检测到 TaroBird 智能体配置</div></article>`;
    return;
  }

  grid.innerHTML = bots
    .map((b) => {
      const cls = b.stalled ? "is-stalled" : b.is_running ? "is-running" : "";
      const pillCls = b.stalled ? "is-warning" : b.is_running ? "is-accent" : "";
      const tpsSub = b.stalled
        ? `静默已达 ${fmtDur(b.silence_sec)}`
        : b.is_running
          ? `${b.state_label} · 已耗时 ${fmtDur(b.elapsed_sec)}`
          : b.last_step_tps
            ? `上轮均速 ${b.last_step_tps.toFixed(1)} tok/s`
            : "待命中";
      const snippetHtml = b.snippet
        ? `<div class="bot-snippet-box"><span class="bot-snippet-text">${esc(b.snippet)}</span></div>`
        : "";
      return `
        <article class="yuke-card bot-card ${cls}">
          <div class="bot-card-head">
            <div>
              <div class="bot-name-row">${esc(b.name)}</div>
              <div class="bot-model-line">${esc(b.engine)} · ${esc(b.normalized_model || b.model || "--")}</div>
            </div>
            <span class="yuke-pill ${pillCls}">
              <span class="yuke-pill-dot"></span>
              <span>${esc(b.state_label)}</span>
            </span>
          </div>

          <div class="bot-speed-row">
            <div>
              <div class="bot-tps-big tabular">${b.current_tps.toFixed(1)}</div>
              <div class="bot-tps-sub tabular">tok/s · ${esc(tpsSub)}</div>
            </div>
            ${buildSparkline(b.sparkline || [], b.stalled ? "var(--yuke-warning)" : "var(--yuke-accent)")}
          </div>

          <div class="bot-today-grid tabular">
            <div class="bot-today-cell">
              <span>今日消耗</span>
              <strong>${fmtCompact(b.today_tokens)}</strong>
            </div>
            <div class="bot-today-cell">
              <span>今日费用</span>
              <strong>${fmtUsd(b.today_cost_usd)}</strong>
            </div>
            <div class="bot-today-cell">
              <span>今日请求</span>
              <strong>${b.today_requests || 0} 次</strong>
            </div>
          </div>
          ${snippetHtml}
        </article>`;
    })
    .join("");
}

function buildSparkline(vals, color) {
  const w = 170;
  const h = 40;
  if (!vals.length || vals.every((v) => v <= 0.05)) {
    return `<svg class="spark-svg" viewBox="0 0 ${w} ${h}" aria-hidden="true"><line x1="6" y1="${h - 8}" x2="${w - 6}" y2="${h - 8}" stroke="var(--yuke-border-strong)" stroke-dasharray="3 3"></line></svg>`;
  }
  const max = Math.max(10, ...vals);
  const pts = vals.map((v, i) => {
    const x = 6 + (i / Math.max(1, vals.length - 1)) * (w - 12);
    const y = h - 6 - (v / max) * (h - 14);
    return `${x.toFixed(1)},${y.toFixed(1)}`;
  });
  return `<svg class="spark-svg" viewBox="0 0 ${w} ${h}" aria-hidden="true"><polyline fill="none" stroke="${color}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" points="${pts.join(" ")}"></polyline></svg>`;
}

async function loadLedger() {
  const data = await invoke("get_request_ledger", {
    scope: state.scope,
    range: state.range,
    botId: state.botId,
    query: state.ledgerQuery,
    limit: state.ledgerLimit,
    offset: state.ledgerOffset,
  }).catch((e) => {
    showToast(`加载请求明细失败：${e}`);
    return null;
  });
  if (!data) return;
  state.ledgerTotal = data.total || 0;
  document.getElementById("ledger-count").textContent = `共 ${state.ledgerTotal.toLocaleString("en-US")} 条记录`;

  const tbody = document.getElementById("ledger-tbody");
  const items = data.items || [];
  if (!items.length) {
    tbody.innerHTML = `<tr><td colspan="8" class="empty-cell">当前条件下暂无匹配的请求明细</td></tr>`;
  } else {
    tbody.innerHTML = items
      .map((r) => `
        <tr>
          <td class="tabular">${esc(fmtTime(r.ts_ms))}</td>
          <td>
            <div class="cell-main">${esc(r.bot_name)}</div>
            <div class="cell-sub" title="${esc(r.title)}">${esc(r.engine)}${r.title ? ` · ${esc(r.title)}` : ""}</div>
          </td>
          <td><span class="yuke-code">${esc(r.model)}</span></td>
          <td class="num-col">${fmtCompact(r.input_tokens)}</td>
          <td class="num-col">${fmtCompact(r.cached_tokens)}</td>
          <td class="num-col">${fmtCompact(r.output_tokens)}</td>
          <td class="num-col">${r.tps ? `${r.tps.toFixed(1)} t/s` : "--"}</td>
          <td class="num-col">${r.unpriced ? "待定价" : fmtUsd(r.cost_usd)}</td>
        </tr>`)
      .join("");
  }

  const totalPages = Math.max(1, Math.ceil(state.ledgerTotal / state.ledgerLimit));
  const curPage = Math.floor(state.ledgerOffset / state.ledgerLimit) + 1;
  document.getElementById("ledger-page-info").textContent = `第 ${curPage} / ${totalPages} 页`;
  document.getElementById("btn-prev-page").disabled = state.ledgerOffset <= 0;
  document.getElementById("btn-next-page").disabled = state.ledgerOffset + state.ledgerLimit >= state.ledgerTotal;
}

async function loadPricing() {
  const data = await invoke("get_pricing_catalog").catch((e) => {
    showToast(`加载价格基准失败：${e}`);
    return null;
  });
  if (!data) return;
  state.pricing = data;
  document.getElementById("pricing-sync-text").textContent = data.gravity_box_loaded
    ? `GravityBox 价目 (${data.pricing_version || "最新"})`
    : "内置参考价";

  const tbody = document.getElementById("pricing-tbody");
  const items = data.items || [];
  const sourceLabel = (s) => ({
    gravitybox: ["GravityBox 同步", "is-accent"],
    reference: ["官方价目基准", ""],
    auto: ["同族自动匹配", ""],
    custom: ["自定义覆盖", "is-accent"],
  }[s] || ["自动识别", ""]);

  tbody.innerHTML = items
    .map((p) => {
      const [label, cls] = sourceLabel(p.source);
      return `
        <tr>
          <td>
            <div class="cell-main yuke-code">${esc(p.model)}</div>
            <div class="cell-sub">${esc(p.platform || "")}</div>
          </td>
          <td><span class="yuke-pill ${cls}"><span class="yuke-pill-dot"></span><span>${esc(label)}</span></span></td>
          <td class="num-col">$${p.input.toFixed(3)}</td>
          <td class="num-col">$${p.cached.toFixed(3)}</td>
          <td class="num-col">$${p.output.toFixed(3)}</td>
        </tr>`;
    })
    .join("");
}

function openPriceDialog(item) {
  const dlg = document.getElementById("price-dialog");
  document.getElementById("pf-model").value = item?.model || "";
  document.getElementById("pf-input").value = item?.matched ? String(item.input) : "0";
  document.getElementById("pf-cached").value = item?.matched ? String(item.cached) : "0";
  document.getElementById("pf-output").value = item?.matched ? String(item.output) : "0";
  dlg.showModal();
}

function wireDialogLightDismiss(dlg) {
  if (!dlg || "closedBy" in HTMLDialogElement.prototype) return;
  dlg.addEventListener("click", (ev) => {
    if (ev.target !== dlg) return;
    const r = dlg.getBoundingClientRect();
    const inside = ev.clientX >= r.left && ev.clientX <= r.right && ev.clientY >= r.top && ev.clientY <= r.bottom;
    if (!inside) dlg.close();
  });
}

// ==================== 视图 4：家庭组云端看板逻辑 ====================

function isThirdPartyModel(name) {
  const s = String(name || "").toLowerCase();
  return s.includes("claude") || s.includes("gpt") || s.includes("opus") || s.includes("sonnet") || s.includes("haiku");
}

function fmtUltraReadable(pct) {
  const p = Number(pct) || 0;
  if (p <= 0) return "0%";
  if (p >= 100) {
    const weeks = (p / 100).toFixed(2).replace(/\.00$/, "");
    return `${weeks} 周满额（${Math.round(p)}%）`;
  }
  return `${p < 1 ? p.toFixed(2) : p.toFixed(1)}%`;
}

function fmtUltraCompact(pct) {
  const p = Number(pct) || 0;
  if (p <= 0) return "0%";
  if (p >= 100) {
    const weeks = (p / 100).toFixed(2).replace(/\.00$/, "");
    return `${weeks} 周满额`;
  }
  return `${p < 1 ? p.toFixed(2) : p.toFixed(1)}%`;
}

function fmtAgo(ts) {
  if (!ts) return "从未同步";
  const diff = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (diff < 30) return "刚刚";
  if (diff < 60) return `${diff} 秒前`;
  if (diff < 3600) return `${Math.floor(diff / 60)} 分钟前`;
  if (diff < 86400) return `${Math.floor(diff / 3600)} 小时前`;
  return `${Math.floor(diff / 86400)} 天前`;
}

function fmtTimeShort(ts) {
  if (!ts) return "--";
  const d = new Date(ts);
  const pad = (x) => String(x).padStart(2, "0");
  return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function fmtResetCountdown(isoStr) {
  if (!isoStr) return "";
  const ms = Date.parse(isoStr) - Date.now();
  if (!Number.isFinite(ms)) return "";
  if (ms <= 0) return "即将重置";
  const mins = Math.ceil(ms / 60000);
  if (mins < 60) return `${mins} 分钟后重置`;
  const hrs = Math.floor(mins / 60);
  const remM = mins % 60;
  if (hrs < 24) return `${hrs} 小时 ${remM} 分后重置`;
  const days = Math.floor(hrs / 24);
  const remH = hrs % 24;
  return `${days} 天 ${remH} 小时后重置`;
}

function splitModelsCost(models) {
  let gUsd = 0;
  let tpUsd = 0;
  for (const m of Array.isArray(models) ? models : []) {
    const c = Number(m?.cost_usd) || 0;
    if (isThirdPartyModel(m?.model || m?.display_name)) tpUsd += c;
    else gUsd += c;
  }
  return { gUsd, tpUsd };
}

function usedFamilyQuotaLevel(pct) {
  const p = Number(pct) || 0;
  if (p >= 90) return "is-danger";
  if (p >= 65) return "is-warn";
  return "";
}

function calcFamilyMemberPools(m) {
  let h5G = 0;
  let h5Tp = 0;
  const h5Obj = m.h5;
  const h5Pool = m.pool_usage?.h5;
  if (h5Obj && (typeof h5Obj.gemini_usd === "number" || typeof h5Obj.third_party_usd === "number")) {
    h5G = Number(h5Obj.gemini_usd) || 0;
    h5Tp = Number(h5Obj.third_party_usd) || 0;
  } else if (h5Pool && (typeof h5Pool.gemini_usd === "number" || typeof h5Pool.third_party_usd === "number")) {
    h5G = Number(h5Pool.gemini_usd) || 0;
    h5Tp = Number(h5Pool.third_party_usd) || 0;
  } else {
    const cutoff = Date.now() - 5 * 3600 * 1000;
    for (const s of Array.isArray(m.recent_timeline) ? m.recent_timeline : []) {
      if ((Number(s?.end_ts) || 0) < cutoff) continue;
      const c = Number(s?.cost_usd) || 0;
      if (isThirdPartyModel(s?.model || s?.display_name)) h5Tp += c;
      else h5G += c;
    }
  }

  let d7G = 0;
  let d7Tp = 0;
  const d7Pool = m.pool_usage?.d7;
  if (
    d7Pool &&
    (typeof d7Pool.gemini_usd === "number" || typeof d7Pool.third_party_usd === "number") &&
    (Number(d7Pool.gemini_usd) || 0) + (Number(d7Pool.third_party_usd) || 0) > 0
  ) {
    d7G = Number(d7Pool.gemini_usd) || 0;
    d7Tp = Number(d7Pool.third_party_usd) || 0;
  } else {
    const sp = splitModelsCost(m.models);
    if (sp.gUsd + sp.tpUsd > 0) {
      d7G = sp.gUsd;
      d7Tp = sp.tpUsd;
    } else {
      d7G = Number(m.d7?.cost_usd) || 0;
    }
  }
  return { h5G, h5Tp, d7G, d7Tp };
}

function getFamilyCnDateOffset(daysOffset) {
  return new Date(Date.now() + 8 * 3600 * 1000 + daysOffset * 86400 * 1000).toISOString().slice(0, 10);
}

function ensureFamilyCustomDates() {
  const sInp = document.getElementById("f-custom-start");
  const eInp = document.getElementById("f-custom-end");
  const today = state.family.overview?.cn_date || getFamilyCnDateOffset(0);
  const minD = getFamilyCnDateOffset(-29);
  if (!state.family.customEnd) state.family.customEnd = today;
  if (!state.family.customStart) state.family.customStart = getFamilyCnDateOffset(-2);
  if (sInp) {
    sInp.min = minD;
    sInp.max = today;
    if (!sInp.value) sInp.value = state.family.customStart;
  }
  if (eInp) {
    eInp.min = minD;
    eInp.max = today;
    if (!eInp.value) eInp.value = state.family.customEnd;
  }
  let start = state.family.customStart || today;
  let end = state.family.customEnd || today;
  if (start > end) {
    const tmp = start;
    start = end;
    end = tmp;
  }
  return { start, end };
}

function calcFamilyMemberPeriodMetrics(m) {
  const range = state.family.range;
  const pools = calcFamilyMemberPools(m);

  if (range === "h5") {
    const h5 = m.h5 || {};
    return {
      label: "近 5 小时消耗",
      shortLabel: "近 5h",
      total_tokens: Number(h5.total_tokens) || 0,
      input_tokens: 0,
      output_tokens: 0,
      cached_tokens: 0,
      requests: Number(h5.requests) || 0,
      cost_usd: Number(h5.cost_usd) || pools.h5G + pools.h5Tp,
      gUsd: pools.h5G,
      tpUsd: pools.h5Tp,
      hasTriBar: false,
    };
  }

  if (range === "h24") {
    const h24 = m.h24 || {};
    const hp = m.pool_usage?.h24 || {};
    const t = m.today || {};
    const hasH24 = (Number(h24.total_tokens) || 0) > 0 || (Number(h24.cost_usd) || 0) > 0 || m.h24 != null;
    const totTok = hasH24 ? Number(h24.total_tokens) || 0 : Number(t.total_tokens) || 0;
    const inpTok = hasH24 ? Number(h24.input_tokens) || 0 : Number(t.input_tokens) || 0;
    const outTok = hasH24 ? Number(h24.output_tokens) || 0 : Number(t.output_tokens) || 0;
    const cacTok = hasH24 ? Number(h24.cached_tokens) || 0 : Number(t.cached_tokens) || 0;
    const reqs = hasH24 ? Number(h24.requests) || 0 : Number(t.requests) || 0;
    const cost = hasH24 ? Number(h24.cost_usd) || 0 : Number(t.cost_usd) || 0;
    let gUsd = 0;
    let tpUsd = 0;
    if (typeof h24.gemini_usd === "number" || typeof h24.third_party_usd === "number") {
      gUsd = Number(h24.gemini_usd) || 0;
      tpUsd = Number(h24.third_party_usd) || 0;
    } else if (typeof hp.gemini_usd === "number" || typeof hp.third_party_usd === "number") {
      gUsd = Number(hp.gemini_usd) || 0;
      tpUsd = Number(hp.third_party_usd) || 0;
    } else {
      gUsd = cost;
    }
    return {
      label: "近 24 小时消耗",
      shortLabel: "近 24h",
      total_tokens: totTok,
      input_tokens: inpTok,
      output_tokens: outTok,
      cached_tokens: cacTok,
      requests: reqs,
      cost_usd: cost || gUsd + tpUsd,
      gUsd,
      tpUsd,
      hasTriBar: inpTok + outTok + cacTok > 0,
    };
  }

  if (range === "d7") {
    const d7 = m.d7 || {};
    return {
      label: "近 7 天消耗",
      shortLabel: "近 7 天",
      total_tokens: Number(d7.total_tokens) || 0,
      input_tokens: 0,
      output_tokens: 0,
      cached_tokens: 0,
      requests: Number(d7.requests) || 0,
      cost_usd: Number(d7.cost_usd) || pools.d7G + pools.d7Tp,
      gUsd: pools.d7G,
      tpUsd: pools.d7Tp,
      hasTriBar: false,
    };
  }

  if (range === "d30") {
    const d30 = m.d30 || {};
    const p30 = m.pool_usage?.d30;
    const totCost = Number(d30.cost_usd) || 0;
    let gUsd = totCost;
    let tpUsd = 0;
    if (p30 && (Number(p30.gemini_usd) || 0) + (Number(p30.third_party_usd) || 0) > 0) {
      gUsd = Number(p30.gemini_usd) || 0;
      tpUsd = Number(p30.third_party_usd) || 0;
    } else {
      const sum7 = pools.d7G + pools.d7Tp;
      if (sum7 > 0) {
        gUsd = totCost * (pools.d7G / sum7);
        tpUsd = totCost * (pools.d7Tp / sum7);
      }
    }
    return {
      label: "近 30 天消耗",
      shortLabel: "近 30 天",
      total_tokens: Number(d30.total_tokens) || 0,
      input_tokens: 0,
      output_tokens: 0,
      cached_tokens: 0,
      requests: Number(d30.requests) || 0,
      cost_usd: totCost,
      gUsd,
      tpUsd,
      hasTriBar: false,
    };
  }

  const { start, end } = ensureFamilyCustomDates();
  const shortLabel = start === end ? start.slice(5) : `${start.slice(5)}~${end.slice(5)}`;
  let totTok = 0;
  let inpTok = 0;
  let outTok = 0;
  let cacTok = 0;
  let reqs = 0;
  let totCost = 0;
  let gUsd = 0;
  let tpUsd = 0;
  let anyPool = false;
  const sum7 = pools.d7G + pools.d7Tp;
  for (const d of Array.isArray(m.daily) ? m.daily : []) {
    const dk = String(d?.date || "");
    if (!dk || dk < start || dk > end) continue;
    totTok += Number(d.total_tokens) || 0;
    inpTok += Number(d.input_tokens) || 0;
    outTok += Number(d.output_tokens) || 0;
    cacTok += Number(d.cached_tokens) || 0;
    reqs += Number(d.requests) || 0;
    const dc = Number(d.cost_usd) || 0;
    totCost += dc;
    if (typeof d.gemini_usd === "number" || typeof d.third_party_usd === "number") {
      anyPool = true;
      gUsd += Number(d.gemini_usd) || 0;
      tpUsd += Number(d.third_party_usd) || 0;
    } else if (sum7 > 0) {
      gUsd += dc * (pools.d7G / sum7);
      tpUsd += dc * (pools.d7Tp / sum7);
    } else {
      gUsd += dc;
    }
  }
  if (!anyPool && totCost > 0 && gUsd + tpUsd === 0) gUsd = totCost;
  return {
    label: start === end ? `${start} 消耗` : `${shortLabel} 消耗`,
    shortLabel,
    total_tokens: totTok,
    input_tokens: inpTok,
    output_tokens: outTok,
    cached_tokens: cacTok,
    requests: reqs,
    cost_usd: totCost,
    gUsd,
    tpUsd,
    hasTriBar: inpTok + outTok + cacTok > 0,
  };
}

function calcMemberUltraForRange(m, range) {
  const b = state.family.basis;
  const gCap = Math.max(10, Number(b.gemini_weekly_usd) || 1330);
  const tpCap = Math.max(1, Number(b.third_party_weekly_usd) || 45);

  if (range === "d7") {
    const sp = splitModelsCost(m.models);
    const totalM = sp.gUsd + sp.tpUsd;
    const gUsd = totalM > 0 ? sp.gUsd : Number(m.d7?.cost_usd) || 0;
    const tpUsd = totalM > 0 ? sp.tpUsd : 0;
    return { gPct: (gUsd / gCap) * 100, tpPct: (tpUsd / tpCap) * 100, gUsd, tpUsd };
  }

  if (range === "today") {
    const todayDate = m.today_date || state.family.overview?.cn_date || "";
    const slots = (Array.isArray(m.recent_timeline) ? m.recent_timeline : []).filter((s) => s.date === todayDate);
    if (slots.length) {
      let gUsd = 0;
      let tpUsd = 0;
      for (const s of slots) {
        const c = Number(s.cost_usd) || 0;
        if (isThirdPartyModel(s.model || s.display_name)) tpUsd += c;
        else gUsd += c;
      }
      const sumSlot = gUsd + tpUsd;
      const totalToday = Number(m.today?.cost_usd) || 0;
      if (totalToday > sumSlot && sumSlot > 0) {
        const ratio = totalToday / sumSlot;
        gUsd *= ratio;
        tpUsd *= ratio;
      } else if (sumSlot === 0) {
        gUsd = totalToday;
      }
      return { gPct: (gUsd / gCap) * 100, tpPct: (tpUsd / tpCap) * 100, gUsd, tpUsd };
    }
    const usd = Number(m.today?.cost_usd) || 0;
    return { gPct: (usd / gCap) * 100, tpPct: 0, gUsd: usd, tpUsd: 0 };
  }

  const total30 = Number(m.d30?.cost_usd) || 0;
  const sp7 = splitModelsCost(m.models);
  const sum7 = sp7.gUsd + sp7.tpUsd;
  if (sum7 > 0) {
    const gUsd = total30 * (sp7.gUsd / sum7);
    const tpUsd = total30 * (sp7.tpUsd / sum7);
    return { gPct: (gUsd / gCap) * 100, tpPct: (tpUsd / tpCap) * 100, gUsd, tpUsd };
  }
  return { gPct: (total30 / gCap) * 100, tpPct: 0, gUsd: total30, tpUsd: 0 };
}

function startFamilyPolling() {
  stopFamilyPolling();
  state.family.timer = setInterval(() => {
    if (!document.hidden && state.view === "family" && !state.family.loading) {
      loadFamilyOverview(true);
    }
  }, 30000);
}

function stopFamilyPolling() {
  if (state.family.timer) {
    clearInterval(state.family.timer);
    state.family.timer = null;
  }
}

function updateFamilyOnlineBadge(onlineCount, memberCount) {
  const badge = document.getElementById("nav-family-badge");
  if (badge) {
    badge.hidden = !onlineCount || onlineCount <= 0;
    badge.textContent = String(onlineCount || 0);
  }
  const dot = document.getElementById("f-online-dot");
  if (dot) dot.className = `f-dot${onlineCount > 0 ? " is-online" : ""}`;
  const txt = document.getElementById("f-online-text");
  if (txt) txt.textContent = `${onlineCount || 0}/${memberCount || 0} 在线`;
}

function renderFamilySyncBar(sync) {
  if (!sync) return;
  state.family.sync = sync;
  const dot = document.getElementById("f-local-dot");
  const txt = document.getElementById("f-local-sync-text");
  if (!dot || !txt) return;

  const who = sync.cloud_alias || sync.member_name || "本机";
  txt.title = `本机（${who}）`;
  if (!sync.configured) {
    dot.className = "f-dot";
    txt.textContent = "未配置上报密钥";
  } else if (!sync.enabled) {
    dot.className = "f-dot";
    txt.textContent = "本机已暂停上报";
  } else if (sync.state === "ok") {
    dot.className = "f-dot is-online";
    txt.textContent = `本机已同步 · ${fmtAgo(sync.last_sync_ts)}`;
  } else if (sync.state === "error") {
    dot.className = "f-dot is-danger";
    txt.textContent = `同步异常：${sync.message || "网络错误"}`;
  } else {
    dot.className = "f-dot is-warn";
    txt.textContent = `本机${sync.message || "准备同步"}`;
  }
}

function showFamilyPanelMode(mode, errMsg = "") {
  const authBox = document.getElementById("family-auth-box");
  const errBox = document.getElementById("family-error-box");
  const content = document.getElementById("family-content");
  if (!authBox || !errBox || !content) return;

  authBox.hidden = mode !== "auth";
  errBox.hidden = mode !== "error";
  content.hidden = mode !== "content";

  if (mode === "auth") {
    const urlInp = document.getElementById("fa-url");
    if (urlInp && !urlInp.value && state.family.config?.cloud_url) {
      urlInp.value = state.family.config.cloud_url;
    }
    document.getElementById("fa-err").textContent = errMsg;
  } else if (mode === "error") {
    document.getElementById("family-error-text").textContent = errMsg || "请检查网络连接或系统代理后重试";
  }
}

async function loadFamilyOverview(silent = false) {
  // 请求序号：多次请求叠加时只渲染最后一次的结果，防止晚到的旧响应覆盖新数据
  const seq = (state.family.loadSeq = (state.family.loadSeq || 0) + 1);
  state.family.loading = true;
  try {
    const env = await invoke("get_family_overview");
    if (seq !== state.family.loadSeq) return;
    if (!env || !env.overview) return;
    state.family.overview = env.overview;
    state.family.localDeviceId = env.local_device_id || "";
    state.family.config = env.config || state.family.config;
    renderFamilySyncBar(env.sync || env.config?.sync_status);
    showFamilyPanelMode("content");
    renderFamilyAll(env.overview);
    if (!silent) showToast("已同步最新家庭组数据");
  } catch (err) {
    if (seq !== state.family.loadSeq) return;
    const msg = String(err || "加载家庭组失败");
    if (!state.family.config) {
      const cfg = await invoke("get_family_config").catch(() => null);
      if (cfg) {
        state.family.config = cfg;
        renderFamilySyncBar(cfg.sync_status);
      }
    }
    if (msg.startsWith("AUTH_REQUIRED:")) {
      const clean = msg.slice("AUTH_REQUIRED:".length);
      showFamilyPanelMode("auth", clean);
    } else {
      if (!state.family.overview) {
        showFamilyPanelMode("error", msg);
      } else if (!silent) {
        showToast(msg);
      }
    }
  } finally {
    if (seq === state.family.loadSeq) state.family.loading = false;
  }
}

async function loadFamilyBadgeSilent() {
  const cfg = await invoke("get_family_config").catch(() => null);
  if (cfg) {
    state.family.config = cfg;
    state.family.localDeviceId = cfg.device_id || "";
    renderFamilySyncBar(cfg.sync_status);
  }
  if (!cfg || !cfg.cloud_url || !cfg.has_admin_pass) return;
  const env = await invoke("get_family_overview").catch(() => null);
  if (env?.overview?.summary) {
    state.family.overview = env.overview;
    state.family.localDeviceId = env.local_device_id || state.family.localDeviceId;
    const s = env.overview.summary;
    updateFamilyOnlineBadge(s.online_count || 0, s.member_count || 0);
  }
}

function renderFamilyAnnounceBtn() {
  const lbl = document.getElementById("btn-f-announce-label");
  const btn = document.getElementById("btn-f-announce");
  if (!lbl || !btn) return;
  const text = String(state.family.overview?.announcement?.text || "");
  lbl.textContent = text ? "公告中" : "公告";
  btn.classList.toggle("yuke-btn-primary", !!text);
  btn.title = text ? `当前公告：${text.slice(0, 80)}${text.length > 80 ? "…" : ""}` : "编辑家庭组公告（成员端会在面板顶部看到）";
}

function openFamilyAnnounceDialog() {
  const ann = state.family.overview?.announcement || {};
  const inp = document.getElementById("f-announce-input");
  inp.value = String(ann.text || "");
  document.getElementById("f-announce-count").textContent = `${inp.value.length} / 1000`;
  document.getElementById("f-announce-hint").textContent = ann.updated_at
    ? `上次更新：${fmtTimeShort(ann.updated_at)}`
    : "";
  document.getElementById("family-announce-dialog").showModal();
  inp.focus();
}

async function saveFamilyAnnouncement(text) {
  try {
    const res = await invoke("save_family_announcement", { text });
    if (state.family.overview) state.family.overview.announcement = res?.announcement || { text, updated_at: Date.now() };
    renderFamilyAnnounceBtn();
    document.getElementById("family-announce-dialog").close();
    showToast(res?.announcement?.text ? "公告已发布，成员下次同步时可见" : "公告已撤下");
  } catch (err) {
    document.getElementById("f-announce-hint").textContent = `保存失败：${err}`;
  }
}

function renderFamilyAll(data) {
  renderFamilyAnnounceBtn();
  if (data.quota_basis) {
    const gw = Number(data.quota_basis.gemini_weekly_usd) || 1330;
    const tpw = Number(data.quota_basis.third_party_weekly_usd) || 45;
    state.family.basis = {
      plan_label: data.quota_basis.plan_label || "Ultra 20x",
      gemini_5h_usd: Number(data.quota_basis.gemini_5h_usd) || Math.max(5, Math.round((gw / 3.6) * 10) / 10),
      gemini_weekly_usd: gw,
      third_party_5h_usd: Number(data.quota_basis.third_party_5h_usd) || Math.max(0.5, Math.round((tpw / 3.6) * 10) / 10),
      third_party_weekly_usd: tpw,
    };
  }
  const b = state.family.basis;
  const basisBtnLbl = document.getElementById("btn-f-basis-label");
  if (basisBtnLbl) basisBtnLbl.textContent = b.plan_label;

  const s = data.summary || {};
  const famModels = splitModelsCost(data.family_models || []);
  const fam7G = (famModels.gUsd / b.gemini_weekly_usd) * 100;
  const fam7Tp = (famModels.tpUsd / b.third_party_weekly_usd) * 100;
  const h24Tok = s.h24_tokens != null ? Number(s.h24_tokens) : Number(s.today_tokens) || 0;
  const h24Cost = s.h24_cost_usd != null ? Number(s.h24_cost_usd) : Number(s.today_cost_usd) || 0;
  const h24Reqs = s.h24_requests != null ? Number(s.h24_requests) : Number(s.today_requests) || 0;
  const h24GUsd = s.h24_gemini_usd != null ? Number(s.h24_gemini_usd) : h24Cost;
  const h24TpUsd = s.h24_third_party_usd != null ? Number(s.h24_third_party_usd) : 0;
  const fam24WeekPct = (h24GUsd / b.gemini_weekly_usd) * 100;
  const fam24H5Pct = (h24GUsd / b.gemini_5h_usd) * 100;
  const fam24TpH5Pct = (h24TpUsd / b.third_party_5h_usd) * 100;
  const fam30Mult = (Number(s.d30_cost_usd) || 0) / b.gemini_weekly_usd;

  const hdrMeta = document.getElementById("f-hdr-meta");
  hdrMeta.textContent = `更新于 ${fmtTimeShort(data.server_ts).slice(-5)}`;
  hdrMeta.title = `上次拉取 ${fmtTimeShort(data.server_ts)} · ${b.plan_label}（Gemini 5h $${b.gemini_5h_usd} / 周 $${b.gemini_weekly_usd} · Claude 5h $${b.third_party_5h_usd} / 周 $${b.third_party_weekly_usd}）`;
  document.getElementById("f-kpi-date").textContent = "";
  document.getElementById("f-kpi-today-tok").textContent = fmtCompact(h24Tok);
  document.getElementById("f-kpi-today-reqs").textContent =
    `${h24Reqs.toLocaleString("en-US")} 轮 · 折合 5h 额 ${fmtUltraRingPct(fam24H5Pct)}${fam24TpH5Pct >= 0.1 ? ` · Claude ${fmtUltraRingPct(fam24TpH5Pct)}` : ""}`;
  document.getElementById("f-kpi-today-cost").textContent = fmtUsd(h24Cost);
  document.getElementById("f-kpi-today-ultra").textContent = `周额 ${fmtUltraRingPct(fam24WeekPct)}`;
  document.getElementById("f-kpi-d7-cost").textContent =
    `7 天 ${fmtUsd(s.d7_cost_usd)}${fam7Tp >= 0.1 ? ` · Claude ${fmtUltraRingPct(fam7Tp)}` : ""}`;
  document.getElementById("f-kpi-d7-tok").textContent = fmtCompact(s.d7_tokens);
  document.getElementById("f-kpi-d7-ultra").textContent = `周额 ${fmtUltraRingPct(fam7G)}`;
  const d30TokEl = document.getElementById("f-kpi-d30-tok");
  d30TokEl.textContent = `30 天 ${fmtCompact(s.d30_tokens)}`;
  d30TokEl.title = `约合 ${fam30Mult.toFixed(2)} 周满额`;
  document.getElementById("f-kpi-members").textContent = `${s.member_count || 0} 台`;

  const members = data.members || [];
  const latestTs = members.length ? Math.max(...members.map((m) => m.last_sync_at || 0)) : 0;
  document.getElementById("f-kpi-latest-sync").textContent =
    latestTs ? `最近同步 ${fmtAgo(latestTs)}` : "等待上报";

  updateFamilyOnlineBadge(s.online_count || 0, s.member_count || 0);
  renderFamilyChart();
  renderFamilyModels(data.family_models || []);
  renderFamilyMembers(members);
}

function renderFamilyChart() {
  const svg = document.getElementById("f-chart-svg");
  const tip = document.getElementById("f-chart-tooltip");
  const box = document.getElementById("f-chart-box");
  const titleEl = document.getElementById("f-chart-title");
  if (!svg || !tip || !box) return;

  const isHourly = state.family.chartMode === "hourly";
  const points = isHourly
    ? state.family.overview?.family_hourly_today || []
    : state.family.overview?.family_daily || [];
  if (titleEl) {
    titleEl.textContent = isHourly ? "今日用量" : "近 14 天走势";
  }
  if (!points.length) {
    svg.innerHTML = "";
    return;
  }

  const maxTok = Math.max(...points.map((d) => d.total_tokens || 0), 1);
  const st = getComputedStyle(document.documentElement);
  const accent = st.getPropertyValue("--yuke-accent").trim() || "#0F766E";
  const muted = st.getPropertyValue("--yuke-text-muted").trim() || "#64748B";
  const grid = st.getPropertyValue("--yuke-border").trim() || "#E5E7EB";

  const W = 600;
  const H = 146;
  const padL = 8;
  const padR = 8;
  const padT = 14;
  const padB = 24;
  const chartW = W - padL - padR;
  const chartH = H - padT - padB;
  const step = chartW / points.length;
  const barW = Math.max(isHourly ? 10 : 12, step * 0.58);

  const gridLines = [0.25, 0.5, 0.75, 1]
    .map((r) => {
      const y = (padT + chartH * (1 - r)).toFixed(1);
      return `<line x1="${padL}" y1="${y}" x2="${W - padR}" y2="${y}" stroke="${grid}" stroke-dasharray="3 4" stroke-width="1" opacity="0.65"/>`;
    })
    .join("");

  const nowHour = new Date().getHours();
  const bars = points
    .map((d, idx) => {
      const ratio = (d.total_tokens || 0) / maxTok;
      const bh = Math.max(d.total_tokens > 0 ? 4 : 2, ratio * chartH);
      const x = padL + idx * step + (step - barW) / 2;
      const y = padT + chartH - bh;
      const isHighlight = isHourly ? idx === nowHour : idx === points.length - 1;
      const opacity = d.total_tokens > 0 ? (isHighlight ? "1" : "0.78") : "0.18";
      const showLabel = isHourly
        ? idx % 3 === 0 || idx === 23
        : idx % 2 === 0 || idx === points.length - 1;
      const xLabel = isHourly ? `${String(d.hour || "").slice(0, 2)}时` : d.label || String(d.date || "").slice(5);
      return (
        `<g class="fc-bar-g" data-idx="${idx}" style="cursor:pointer">` +
        `<rect x="${(padL + idx * step).toFixed(1)}" y="${padT}" width="${step.toFixed(1)}" height="${chartH}" fill="transparent"/>` +
        `<rect x="${x.toFixed(1)}" y="${y.toFixed(1)}" width="${barW.toFixed(1)}" height="${bh.toFixed(1)}" rx="3.5" fill="${accent}" opacity="${opacity}"/>` +
        (showLabel
          ? `<text x="${(x + barW / 2).toFixed(1)}" y="${H - 6}" text-anchor="middle" font-size="10.5" fill="${muted}">${esc(xLabel)}</text>`
          : "") +
        `</g>`
      );
    })
    .join("");

  svg.innerHTML = gridLines + bars;
  svg.querySelectorAll(".fc-bar-g").forEach((g) => {
    g.addEventListener("mouseenter", () => {
      const idx = Number(g.dataset.idx);
      const d = points[idx];
      if (!d) return;
      const head = isHourly ? `今日 ${d.hour}–${String(idx).padStart(2, "0")}:59` : d.date;
      const uPct = ((Number(d.cost_usd) || 0) / (state.family.basis.gemini_weekly_usd || 1330)) * 100;
      tip.textContent = `${head} · ${fmtCompact(d.total_tokens)} tok · ${fmtUsd(d.cost_usd)} · 约耗 ${fmtUltraCompact(uPct)} 周额`;
      const rect = box.getBoundingClientRect();
      const leftPct = (idx + 0.5) / points.length;
      tip.style.left = `${Math.min(Math.max(leftPct * rect.width, 115), rect.width - 115)}px`;
      tip.style.top = "8px";
      tip.style.opacity = "1";
    });
    g.addEventListener("mouseleave", () => {
      tip.style.opacity = "0";
    });
  });
}

function renderFamilyModels(models) {
  const el = document.getElementById("f-models-list");
  if (!el) return;
  if (!models.length) {
    el.innerHTML = `<div class="stat-sub" style="padding:18px 0;text-align:center;">暂无模型消耗记录</div>`;
    return;
  }
  const total = models.reduce((s, m) => s + (m.total_tokens || 0), 0) || 1;
  el.innerHTML = models
    .slice(0, 6)
    .map((m) => {
      const pct = ((m.total_tokens || 0) / total) * 100;
      return `
        <div class="f-model-row" title="${esc(`${m.model} · ${fmtCompact(m.total_tokens)} · ${fmtUsd(m.cost_usd)} (${pct.toFixed(1)}%)`)}">
          <div class="f-model-top">
            <span class="f-model-name">${esc(m.model)}</span>
            <span class="f-model-stat tabular">${fmtCompact(m.total_tokens)} · ${pct.toFixed(0)}%</span>
          </div>
          <div class="f-bar-track"><div class="f-bar-fill" style="width:${Math.max(2, pct).toFixed(1)}%"></div></div>
        </div>`;
    })
    .join("");
}

function renderFamilyQuotaExchangeBlock(pm) {
  const b = state.family.basis;
  const g5hCap = Math.max(5, Number(b.gemini_5h_usd) || 370);
  const gWeekCap = Math.max(10, Number(b.gemini_weekly_usd) || 1330);
  const tp5hCap = Math.max(0.5, Number(b.third_party_5h_usd) || 12.5);
  const tpWeekCap = Math.max(1, Number(b.third_party_weekly_usd) || 45);
  const bothActive = pm.gUsd > 0 && pm.tpUsd > 0;

  const pools = [
    {
      name: "Gemini",
      usd: pm.gUsd,
      weekCap: gWeekCap,
      h5Cap: g5hCap,
      weekPct: (pm.gUsd / gWeekCap) * 100,
      h5Pct: (pm.gUsd / g5hCap) * 100,
    },
    {
      name: "Claude / GPT",
      usd: pm.tpUsd,
      weekCap: tpWeekCap,
      h5Cap: tp5hCap,
      weekPct: (pm.tpUsd / tpWeekCap) * 100,
      h5Pct: (pm.tpUsd / tp5hCap) * 100,
    },
  ];

  return pools
    .map((p) => {
      const isZero = p.usd <= 0;
      const wLvl = usedFamilyQuotaLevel(p.weekPct);
      const hLvl = usedFamilyQuotaLevel(p.h5Pct);
      const tip = `${p.name} · ${pm.shortLabel} ${fmtUsd(p.usd)}（${b.plan_label} 基准：周 $${p.weekCap} / 5h $${p.h5Cap}）`;
      return `
        <div class="quota-ring-group${isZero ? " is-zero" : ""}" title="${esc(tip)}">
          <div class="quota-ring-head">
            <span>${esc(p.name)}</span>
            ${bothActive ? `<span class="quota-ring-usd tabular">${fmtUsd(p.usd)}</span>` : ""}
          </div>
          <div class="quota-ring-row">
            <span class="quota-ring-label">周已用</span>
            <span class="quota-ring-val-wrap tabular">
              <span class="quota-ring-pct${isZero ? " is-zero" : wLvl ? ` ${wLvl}` : ""}">${fmtUltraRingPct(p.weekPct)}</span>
              ${buildQuotaRingSvg(p.weekPct, wLvl)}
            </span>
          </div>
          <div class="quota-ring-row">
            <span class="quota-ring-label">5h 已用</span>
            <span class="quota-ring-val-wrap tabular">
              <span class="quota-ring-pct${isZero ? " is-zero" : hLvl ? ` ${hLvl}` : ""}">${fmtUltraRingPct(p.h5Pct)}</span>
              ${buildQuotaRingSvg(p.h5Pct, hLvl)}
            </span>
          </div>
        </div>`;
    })
    .join("");
}

function renderFamilyMembers(members) {
  const grid = document.getElementById("f-members-grid");
  if (!grid) return;
  if (!members.length) {
    grid.innerHTML = `
      <div class="f-empty-box">
        <div style="font-size:14.5px;font-weight:700;color:var(--yuke-text);margin-bottom:6px;">还没有家庭组成员上报数据</div>
        <div style="font-size:12.5px;">本机开启自动上报后将立即出现；把轻量家庭版 <code class="yuke-code">YukeAgyPulse.exe</code> 发给家庭成员双击即可接入。</div>
      </div>`;
    return;
  }

  const sorted = [...members].sort((a, b) => {
    if (state.family.sort === "d7") return (b.d7?.total_tokens || 0) - (a.d7?.total_tokens || 0);
    if (state.family.sort === "recent") return (b.last_sync_at || 0) - (a.last_sync_at || 0);
    const a24 = a.h24?.total_tokens ?? a.today?.total_tokens ?? 0;
    const b24 = b.h24?.total_tokens ?? b.today?.total_tokens ?? 0;
    return b24 - a24 || (b.last_sync_at || 0) - (a.last_sync_at || 0);
  });

  grid.innerHTML = sorted
    .map((m) => {
      const pm = calcFamilyMemberPeriodMetrics(m);
      const sum3 = pm.cached_tokens + pm.input_tokens + pm.output_tokens;
      const pCache = sum3 > 0 ? (pm.cached_tokens / sum3) * 100 : 0;
      const pInput = sum3 > 0 ? (pm.input_tokens / sum3) * 100 : 0;
      const pOutput = sum3 > 0 ? (pm.output_tokens / sum3) * 100 : 0;
      const isLocal = Boolean(state.family.localDeviceId && m.device_id === state.family.localDeviceId);

      const daily14 = (Array.isArray(m.daily) ? m.daily : []).slice(-14);
      const maxD = Math.max(...daily14.map((d) => d.total_tokens || 0), 1);
      const miniBars = daily14
        .map((d, idx) => {
          const h = d.total_tokens > 0 ? Math.max(16, Math.round((d.total_tokens / maxD) * 100)) : 12;
          const cls = `f-mini-bar${d.total_tokens > 0 ? " has-val" : ""}${idx === daily14.length - 1 ? " is-last" : ""}`;
          return `<div class="${cls}" style="height:${h}%" title="${esc(`${d.date} · ${fmtCompact(d.total_tokens)} tok · ${fmtUsd(d.cost_usd)}`)}"></div>`;
        })
        .join("");

      const subIdent = [m.hostname, m.username].filter(Boolean).join(" / ");
      const identTip = [
        m.is_online ? "在线" : "离线",
        subIdent,
        m.alias && m.reported_name && m.alias !== m.reported_name ? `自报 ${m.reported_name}` : "",
        (m.app_sources || []).length ? `来源 ${m.app_sources.join(" / ")}` : "",
      ]
        .filter(Boolean)
        .join(" · ");

      const drawerTab = state.family.drawerState.get(m.device_id) || "";
      let drawerHtml = "";
      if (drawerTab === "timeline") {
        const hrs =
          Array.isArray(m.hourly_today) && m.hourly_today.length === 24
            ? m.hourly_today
            : Array.from({ length: 24 }, (_, h) => ({
                hour: `${String(h).padStart(2, "0")}:00`,
                total_tokens: 0,
                cost_usd: 0,
                requests: 0,
              }));
        const maxH = Math.max(...hrs.map((x) => x.total_tokens || 0), 1);
        const hCols = hrs
          .map((h) => {
            const pct = h.total_tokens > 0 ? Math.max(18, Math.round((h.total_tokens / maxH) * 100)) : 10;
            return `<div class="f-h-col${h.total_tokens > 0 ? " has-val" : ""}" style="height:${pct}%" title="${esc(`今日 ${h.hour} · ${fmtCompact(h.total_tokens)} tok · ${fmtUsd(h.cost_usd)} · ${h.requests || 0} 轮`)}"></div>`;
          })
          .join("");
        const slots = Array.isArray(m.recent_timeline) ? m.recent_timeline : [];
        const todayDate = state.family.overview?.cn_date || m.today_date || "";
        const tlRows = slots.length
          ? slots
              .slice(0, 20)
              .map((s) => {
                const dayTag = s.date === todayDate ? "今天" : String(s.date || "").slice(5);
                const span = s.start_label === s.end_label ? s.start_label : `${s.start_label}–${s.end_label}`;
                const isTp = isThirdPartyModel(s.model || s.display_name);
                const cap = isTp
                  ? state.family.basis.third_party_weekly_usd || 45
                  : state.family.basis.gemini_weekly_usd || 1330;
                const slotPct = ((Number(s.cost_usd) || 0) / cap) * 100;
                const poolTag = isTp ? "Claude 周额" : "Gemini 周额";
                return `
                  <div class="f-tl-row tabular">
                    <span class="f-tl-time">${esc(`${dayTag} ${span}`)}</span>
                    <span class="f-tl-model">${esc(s.display_name || s.model)} · ${s.requests || 0} 轮</span>
                    <span class="f-tl-val" title="${esc(poolTag)}">${fmtCompact(s.total_tokens)} · ${fmtUltraRingPct(slotPct)}</span>
                  </div>`;
              })
              .join("")
          : `<div class="stat-sub">暂无分时段记录</div>`;
        drawerHtml = `
          <div class="f-drawer-box">
            <div>
              <div style="font-weight:700;margin-bottom:5px;color:var(--yuke-text-secondary);">今日逐时</div>
              <div class="f-hourly-strip">${hCols}</div>
              <div class="f-hourly-axis tabular"><span>00时</span><span>06时</span><span>12时</span><span>18时</span><span>23时</span></div>
            </div>
            <div>
              <div style="font-weight:700;margin-bottom:4px;color:var(--yuke-text-secondary);">近期时段</div>
              <div class="f-tl-list">${tlRows}</div>
            </div>
          </div>`;
      } else if (drawerTab === "events") {
        const evs = m.recent_events || [];
        drawerHtml = `
          <div class="f-drawer-box">
            <div style="font-weight:700;color:var(--yuke-text-secondary);">同步记录</div>
            ${
              evs.length
                ? evs
                    .slice(0, 8)
                    .map((ev) => {
                      const gWeekPct =
                        ((Number(ev.today_cost_usd) || 0) / (state.family.basis.gemini_weekly_usd || 1330)) * 100;
                      return `
                        <div class="f-ev-row tabular">
                          <span>${fmtTimeShort(ev.synced_at)}</span>
                          <span>${fmtCompact(ev.today_tokens)} · ${fmtUsd(ev.today_cost_usd)}</span>
                          <span>周额 ${fmtUltraRingPct(gWeekPct)}</span>
                        </div>`;
                    })
                    .join("")
                : `<div class="stat-sub">暂无历史同步记录</div>`
            }
          </div>`;
      }

      return `
        <article class="yuke-card f-member-card" data-dev="${esc(m.device_id)}">
          <div class="fm-head">
            <div class="fm-ident" title="${esc(identTip)}">
              <span class="f-dot${m.is_online ? " is-online" : ""}"></span>
              <div class="fm-name-row">
                <span class="fm-name">${esc(m.display_name)}</span>
                ${isLocal ? `<span class="f-tag is-accent">本机</span>` : ""}
                ${m.tamper_count > 0 ? `<span class="f-tag is-danger">回滚 ×${m.tamper_count}</span>` : ""}
              </div>
            </div>
            <div class="fm-actions">
              <span class="fm-sync-time tabular" title="${esc(fmtTimeShort(m.last_sync_at))}">${fmtAgo(m.last_sync_at)}</span>
              <button type="button" class="yuke-btn yuke-btn-sm yuke-btn-ghost yuke-btn-icon js-f-rename" data-dev="${esc(m.device_id)}" title="修改备注名称" aria-label="修改备注名称">
                <i data-lucide="pencil"></i>
              </button>
              <button type="button" class="yuke-btn yuke-btn-sm yuke-btn-ghost yuke-btn-icon js-f-delete" data-dev="${esc(m.device_id)}" title="移除此设备" aria-label="移除此设备">
                <i data-lucide="trash-2"></i>
              </button>
            </div>
          </div>

          ${
            m.tamper_count > 0
              ? `<div class="f-tamper-banner">
                  <span>${esc(m.tamper_note || "检测到同日用量异常回落，已锁定云端高水位峰值")}</span>
                  <button type="button" class="yuke-btn yuke-btn-sm yuke-btn-ghost js-f-clear-alert" data-dev="${esc(m.device_id)}" style="color:var(--yuke-danger);flex-shrink:0;">忽略</button>
                </div>`
              : ""
          }

          <div class="fm-hero">
            <div class="fm-hero-top tabular">
              <div class="fm-hero-left">
                <span class="fm-usage-num">${fmtCompact(pm.total_tokens)}</span>
                <span class="fm-usage-cost">${fmtUsd(pm.cost_usd)}</span>
              </div>
              <span class="fm-hero-reqs">${pm.requests} 轮</span>
            </div>
            ${
              pm.hasTriBar
                ? `<div class="f-tri-bar" title="${esc(`${pm.shortLabel} Token 构成：缓存 / 输入 / 输出`)}">
                    <div class="f-tri-seg cache" style="width:${pCache.toFixed(1)}%"></div>
                    <div class="f-tri-seg input" style="width:${pInput.toFixed(1)}%"></div>
                    <div class="f-tri-seg output" style="width:${pOutput.toFixed(1)}%"></div>
                  </div>
                  <div class="fm-tri-legend tabular">
                    <span><i class="tri-dot dot-cache"></i>缓存 ${fmtCompact(pm.cached_tokens)}</span>
                    <span><i class="tri-dot dot-input"></i>输入 ${fmtCompact(pm.input_tokens)}</span>
                    <span><i class="tri-dot dot-output"></i>输出 ${fmtCompact(pm.output_tokens)}</span>
                  </div>`
                : ""
            }
          </div>

          <div class="fm-quota-box">
            ${renderFamilyQuotaExchangeBlock(pm)}
          </div>

          <div class="fm-foot">
            <div class="f-mini-bars">${miniBars || `<span class="stat-sub">暂无走势</span>`}</div>
            <div class="fm-foot-btns">
              <button type="button" class="yuke-btn yuke-btn-sm ${drawerTab === "timeline" ? "yuke-btn-primary" : "yuke-btn-ghost"} js-f-drawer" data-dev="${esc(m.device_id)}" data-tab="timeline">明细</button>
              <button type="button" class="yuke-btn yuke-btn-sm ${drawerTab === "events" ? "yuke-btn-primary" : "yuke-btn-ghost"} js-f-drawer" data-dev="${esc(m.device_id)}" data-tab="events">流水</button>
            </div>
          </div>
          ${drawerHtml}
        </article>`;
    })
    .join("");

  if (window.lucide) window.lucide.createIcons();

  grid.querySelectorAll(".js-f-rename").forEach((btn) => {
    btn.addEventListener("click", () => openFamilyAliasDialog(btn.dataset.dev));
  });
  grid.querySelectorAll(".js-f-delete").forEach((btn) => {
    btn.addEventListener("click", () => openFamilyDeleteDialog(btn.dataset.dev));
  });
  grid.querySelectorAll(".js-f-clear-alert").forEach((btn) => {
    btn.addEventListener("click", async () => {
      try {
        await invoke("clear_family_alert", { deviceId: btn.dataset.dev });
        showToast("已清除该设备回滚告警");
        await loadFamilyOverview(true);
      } catch (e) {
        showToast(`清除告警失败：${e}`);
      }
    });
  });
  grid.querySelectorAll(".js-f-drawer").forEach((btn) => {
    btn.addEventListener("click", () => {
      const id = btn.dataset.dev;
      const tab = btn.dataset.tab;
      if (state.family.drawerState.get(id) === tab) state.family.drawerState.delete(id);
      else state.family.drawerState.set(id, tab);
      if (state.family.overview) renderFamilyMembers(state.family.overview.members || []);
    });
  });
}

function openFamilyAliasDialog(deviceId) {
  const m = (state.family.overview?.members || []).find((x) => x.device_id === deviceId);
  if (!m) return;
  state.family.editingDeviceId = deviceId;
  document.getElementById("f-alias-sub").textContent =
    `设备：${[m.hostname, m.username].filter(Boolean).join(" / ") || deviceId}`;
  const inp = document.getElementById("f-alias-input");
  inp.value = m.alias || "";
  document.getElementById("family-alias-dialog").showModal();
  inp.focus();
  inp.select();
}

function openFamilyDeleteDialog(deviceId) {
  const m = (state.family.overview?.members || []).find((x) => x.device_id === deviceId);
  if (!m) return;
  state.family.deletingDeviceId = deviceId;
  document.getElementById("f-delete-desc").textContent =
    `确定移除设备「${m.display_name}」的云端记录吗？（若该设备再次开启同步仍会重新上报）`;
  document.getElementById("family-delete-dialog").showModal();
}

function openFamilyBasisDialog() {
  document.getElementById("f-basis-label").value = state.family.basis.plan_label || "Ultra 20x";
  document.getElementById("f-basis-g5h").value = String(state.family.basis.gemini_5h_usd || 370);
  document.getElementById("f-basis-g").value = String(state.family.basis.gemini_weekly_usd || 1330);
  document.getElementById("f-basis-tp5h").value = String(state.family.basis.third_party_5h_usd || 12.5);
  document.getElementById("f-basis-tp").value = String(state.family.basis.third_party_weekly_usd || 45);
  document.getElementById("f-basis-hint").textContent = "";
  document.getElementById("family-basis-dialog").showModal();
}

function autoCalibrateFamilyBasis() {
  const members = state.family.overview?.members || [];
  let totalG7 = 0;
  let totalTp7 = 0;
  let totalG5h = 0;
  let totalTp5h = 0;
  let usedGWeek = null;
  let usedTpWeek = null;
  let usedG5h = null;
  let usedTp5h = null;
  for (const m of members) {
    const pools = calcFamilyMemberPools(m);
    totalG7 += pools.d7G;
    totalTp7 += pools.d7Tp;
    totalG5h += pools.h5G;
    totalTp5h += pools.h5Tp;
    if (!m.cli_available) continue;
    for (const g of m.quota?.groups || []) {
      for (const b of g.buckets || []) {
        if (b.disabled) continue;
        const used = 1 - (Number(b.remaining_fraction) || 0);
        if (b.id === "gemini-weekly" && used >= 0.08 && (usedGWeek === null || used > usedGWeek)) usedGWeek = used;
        if (b.id === "3p-weekly" && used >= 0.15 && (usedTpWeek === null || used > usedTpWeek)) usedTpWeek = used;
        if (b.id === "gemini-5h" && used >= 0.10 && (usedG5h === null || used > usedG5h)) usedG5h = used;
        if (b.id === "3p-5h" && used >= 0.15 && (usedTp5h === null || used > usedTp5h)) usedTp5h = used;
      }
    }
  }
  const bestG = usedGWeek && totalG7 > 5 ? Math.round(totalG7 / usedGWeek) : null;
  const bestTp = usedTpWeek && totalTp7 > 1 ? Math.round((totalTp7 / usedTpWeek) * 10) / 10 : null;
  const bestG5h = usedG5h && totalG5h > 5
    ? Math.round((totalG5h / usedG5h) * 10) / 10
    : bestG
      ? Math.max(5, Math.round((bestG / 3.6) * 10) / 10)
      : null;
  const bestTp5h = usedTp5h && totalTp5h > 0.5
    ? Math.round((totalTp5h / usedTp5h) * 10) / 10
    : bestTp
      ? Math.max(0.5, Math.round((bestTp / 3.6) * 10) / 10)
      : null;

  const hint = document.getElementById("f-basis-hint");
  if (bestG || bestTp || bestG5h || bestTp5h) {
    if (bestG5h) document.getElementById("f-basis-g5h").value = String(bestG5h);
    if (bestG) document.getElementById("f-basis-g").value = String(bestG);
    if (bestTp5h) document.getElementById("f-basis-tp5h").value = String(bestTp5h);
    if (bestTp) document.getElementById("f-basis-tp").value = String(bestTp);
    const parts = [];
    if (bestG5h) parts.push(`Gemini 5h ≈ $${bestG5h}`);
    if (bestG) parts.push(`周 ≈ $${bestG}`);
    if (bestTp5h) parts.push(`Claude 5h ≈ $${bestTp5h}`);
    if (bestTp) parts.push(`周 ≈ $${bestTp}`);
    hint.textContent = `已按全家庭近 5h/7 天汇总消费与实测扣减比例反推：${parts.join("，")}。点击「保存基准」生效。`;
  } else {
    hint.textContent = "当前暂无满足反推条件的实测样本（或刚重置），建议保留 Ultra 20x 默认基准（$370 / $1330 · $12.5 / $45）。";
  }
}

async function openFamilySettingsDialog() {
  const cfg = (await invoke("get_family_config").catch(() => null)) || state.family.config;
  if (cfg) state.family.config = cfg;
  document.getElementById("fs-url").value = cfg?.cloud_url || "";
  const pwInp = document.getElementById("fs-pass");
  pwInp.value = "";
  pwInp.placeholder = cfg?.has_admin_pass ? "已保存，留空保持不变" : "请输入管理员查看口令";
  document.getElementById("fs-sync-enabled").checked = Boolean(cfg?.sync_enabled);
  document.getElementById("fs-member-name").value = cfg?.member_name || "";
  document.getElementById("fs-device-id").textContent = cfg?.device_id || "--";
  document.getElementById("family-settings-dialog").showModal();
  if (window.lucide) window.lucide.createIcons();
}

async function triggerFamilySyncNow(silent = false) {
  if (state.family.syncing) return;
  state.family.syncing = true;
  const btn = document.getElementById("btn-f-sync-now");
  if (btn) btn.disabled = true;
  try {
    const sync = await invoke("sync_family_now");
    if (sync) {
      renderFamilySyncBar(sync);
      if (!silent) {
        showToast(sync.state === "ok" ? "本机 Antigravity 数据与配额已上报至家庭组" : sync.message || "上报完成");
      }
      if (state.view === "family") await loadFamilyOverview(true);
    }
  } catch (e) {
    if (!silent) showToast(`上报失败：${e}`);
  } finally {
    state.family.syncing = false;
    if (btn) btn.disabled = false;
  }
}

function bindEvents() {
  document.querySelectorAll(".yuke-wb-nav-item[data-view]").forEach((btn) => {
    btn.addEventListener("click", () => switchView(btn.dataset.view));
  });

  document.getElementById("btn-theme").addEventListener("click", () => {
    applyTheme(state.theme === "dark" ? "light" : "dark", true);
  });

  const sidebar = document.getElementById("sidebar");
  if (localStorage.getItem(SIDEBAR_KEY) === "1") {
    sidebar.classList.add("is-collapsed");
  }
  document.getElementById("btn-collapse-sidebar").addEventListener("click", () => {
    sidebar.classList.toggle("is-collapsed");
    try {
      localStorage.setItem(SIDEBAR_KEY, sidebar.classList.contains("is-collapsed") ? "1" : "0");
    } catch (_) {}
  });

  document.getElementById("btn-open-widget").addEventListener("click", () => {
    invoke("show_widget").catch(() => {});
  });

  document.querySelectorAll("[data-range]").forEach((btn) => {
    btn.addEventListener("click", () => {
      state.range = btn.dataset.range;
      state.ledgerOffset = 0;
      document.querySelectorAll("[data-range]").forEach((b) => b.classList.toggle("is-active", b === btn));
      if (state.view === "usage") loadUsage();
      if (state.view === "ledger") loadLedger();
    });
  });

  document.querySelectorAll("[data-scope]").forEach((btn) => {
    btn.addEventListener("click", () => {
      state.scope = btn.dataset.scope;
      state.ledgerOffset = 0;
      document.querySelectorAll("[data-scope]").forEach((b) => b.classList.toggle("is-active", b === btn));
      if (state.scope === "deepseek") setQuotaTab("workbuddy", false);
      if (state.scope === "codex") setQuotaTab("codex", false);
      if (state.scope === "antigravity") setQuotaTab("antigravity", false);
      if (state.view === "usage") loadUsage();
      if (state.view === "ledger") loadLedger();
      if (state.view === "live" && state.live) renderLive(state.live);
    });
  });

  document.querySelectorAll("[data-qtab]").forEach((btn) => {
    btn.addEventListener("click", () => {
      setQuotaTab(btn.dataset.qtab, true);
    });
  });

  const wbDlg = document.getElementById("wb-detail-dialog");
  wireDialogLightDismiss(wbDlg);
  document.getElementById("btn-wb-detail")?.addEventListener("click", () => {
    renderWorkBuddyDetailDialog(state.summary?.workbuddy_quota);
    wbDlg?.showModal();
    if (window.lucide) window.lucide.createIcons();
  });
  document.getElementById("btn-wb-live-refresh")?.addEventListener("click", triggerWorkBuddyLiveRefresh);
  document.getElementById("btn-wb-dialog-refresh")?.addEventListener("click", triggerWorkBuddyLiveRefresh);

  document.getElementById("bot-select").addEventListener("change", (ev) => {
    state.botId = ev.target.value || "all";
    state.ledgerOffset = 0;
    if (state.view === "usage") loadUsage();
    if (state.view === "ledger") loadLedger();
  });

  document.querySelectorAll("[data-metric]").forEach((btn) => {
    btn.addEventListener("click", () => {
      state.metric = btn.dataset.metric;
      document.querySelectorAll("[data-metric]").forEach((b) => b.classList.toggle("is-active", b === btn));
      if (state.summary) renderBarChart(state.summary);
    });
  });

  document.getElementById("live-status-pill").addEventListener("click", () => switchView("live"));
  document.getElementById("btn-goto-pricing").addEventListener("click", () => switchView("pricing"));
  document.getElementById("btn-fix-unpriced").addEventListener("click", () => switchView("pricing"));
  document.getElementById("btn-goto-ledger").addEventListener("click", () => switchView("ledger"));

  document.getElementById("btn-refresh").addEventListener("click", async () => {
    if (state.view === "family") {
      await triggerFamilySyncNow(true);
      await loadFamilyOverview(false);
      return;
    }
    const snap = await invoke("refresh_all").catch(() => null);
    if (snap) renderLive(snap);
    if (state.view === "usage") await loadUsage(true);
    if (state.view === "ledger") await loadLedger();
    if (state.view === "pricing") await loadPricing();
    showToast("已重新扫描本地遥测数据");
  });

  // 家庭组交互与弹窗绑定
  wireDialogLightDismiss(document.getElementById("family-alias-dialog"));
  wireDialogLightDismiss(document.getElementById("family-basis-dialog"));
  wireDialogLightDismiss(document.getElementById("family-settings-dialog"));
  wireDialogLightDismiss(document.getElementById("family-delete-dialog"));

  document.getElementById("btn-f-basis")?.addEventListener("click", openFamilyBasisDialog);
  wireDialogLightDismiss(document.getElementById("family-announce-dialog"));
  document.getElementById("btn-f-announce")?.addEventListener("click", openFamilyAnnounceDialog);
  document.getElementById("f-announce-input")?.addEventListener("input", (e) => {
    document.getElementById("f-announce-count").textContent = `${e.target.value.length} / 1000`;
  });
  document.getElementById("family-announce-form")?.addEventListener("submit", (e) => {
    e.preventDefault();
    saveFamilyAnnouncement(document.getElementById("f-announce-input").value);
  });
  document.getElementById("btn-f-announce-clear")?.addEventListener("click", () => saveFamilyAnnouncement(""));
  document.getElementById("btn-fs-invite")?.addEventListener("click", async () => {
    try {
      const code = await invoke("get_family_invite_code");
      await navigator.clipboard.writeText(code);
      showToast("已复制家人邀请码，发给家人粘贴到家庭版「设置」即可接入");
    } catch (err) {
      showToast(`复制邀请码失败：${err}`);
    }
  });
  document.getElementById("btn-f-settings")?.addEventListener("click", openFamilySettingsDialog);
  document.getElementById("btn-f-error-settings")?.addEventListener("click", openFamilySettingsDialog);
  document.getElementById("btn-f-retry")?.addEventListener("click", () => loadFamilyOverview(false));
  document.getElementById("btn-f-sync-now")?.addEventListener("click", () => triggerFamilySyncNow(false));

  const openCloudWeb = () => {
    const url = state.family.config?.cloud_url || "";
    if (!url) {
      showToast("请先在「同步与设置」中配置云端看板地址");
      return;
    }
    invoke("open_external_url", { url }).catch((e) => showToast(`打开网页失败：${e}`));
  };
  document.getElementById("btn-f-web")?.addEventListener("click", openCloudWeb);
  document.getElementById("btn-fs-open-web")?.addEventListener("click", openCloudWeb);

  const revealLiteClient = () => {
    invoke("reveal_lite_client")
      .then((p) => showToast(`已定位轻量家庭版：${p}`))
      .catch((e) => showToast(String(e)));
  };
  document.getElementById("btn-f-reveal-lite")?.addEventListener("click", revealLiteClient);
  document.getElementById("btn-fs-reveal-lite")?.addEventListener("click", revealLiteClient);

  document.getElementById("btn-fs-copy-url")?.addEventListener("click", async () => {
    const url = document.getElementById("fs-url").value.trim() || state.family.config?.cloud_url || "";
    if (!url) {
      showToast("尚未填写云端地址");
      return;
    }
    try {
      await navigator.clipboard.writeText(url);
      showToast("已复制云端看板地址");
    } catch (_) {
      showToast(`云端地址：${url}`);
    }
  });

  document.getElementById("f-chart-mode-seg")?.addEventListener("click", (e) => {
    const btn = e.target.closest("[data-fcmode]");
    if (!btn) return;
    state.family.chartMode = btn.dataset.fcmode;
    document.querySelectorAll("#f-chart-mode-seg .seg-btn").forEach((b) => b.classList.toggle("is-active", b === btn));
    if (state.family.overview) renderFamilyChart();
  });

  document.getElementById("f-sort-seg")?.addEventListener("click", (e) => {
    const btn = e.target.closest("[data-fsort]");
    if (!btn) return;
    state.family.sort = btn.dataset.fsort;
    document.querySelectorAll("#f-sort-seg .seg-btn").forEach((b) => b.classList.toggle("is-active", b === btn));
    if (state.family.overview) renderFamilyMembers(state.family.overview.members || []);
  });

  document.getElementById("f-range-seg")?.addEventListener("click", (e) => {
    const btn = e.target.closest("[data-frange]");
    if (!btn) return;
    state.family.range = btn.dataset.frange;
    document.querySelectorAll("#f-range-seg .seg-btn").forEach((b) => b.classList.toggle("is-active", b === btn));
    const bar = document.getElementById("f-custom-range-bar");
    if (bar) {
      bar.hidden = state.family.range !== "custom";
      if (state.family.range === "custom") ensureFamilyCustomDates();
    }
    if (state.family.overview) renderFamilyMembers(state.family.overview.members || []);
  });

  document.getElementById("f-custom-start")?.addEventListener("change", (e) => {
    state.family.customStart = e.target.value;
    if (state.family.overview && state.family.range === "custom") {
      renderFamilyMembers(state.family.overview.members || []);
    }
  });

  document.getElementById("f-custom-end")?.addEventListener("change", (e) => {
    state.family.customEnd = e.target.value;
    if (state.family.overview && state.family.range === "custom") {
      renderFamilyMembers(state.family.overview.members || []);
    }
  });

  document.getElementById("family-auth-form")?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const cloudUrl = document.getElementById("fa-url").value.trim();
    const adminPass = document.getElementById("fa-pass").value.trim();
    if (!cloudUrl || !adminPass) return;
    document.getElementById("fa-err").textContent = "";
    try {
      const cfg = await invoke("save_family_config", {
        cloudUrl,
        adminPass,
        clearPass: false,
        syncEnabled: state.family.config ? state.family.config.sync_enabled : true,
        memberName: state.family.config?.member_name || "",
      });
      if (cfg) state.family.config = cfg;
      await loadFamilyOverview(false);
    } catch (err) {
      document.getElementById("fa-err").textContent = String(err || "连接失败");
    }
  });

  document.getElementById("family-alias-form")?.addEventListener("submit", async (e) => {
    e.preventDefault();
    if (!state.family.editingDeviceId) return;
    const alias = document.getElementById("f-alias-input").value.trim();
    try {
      await invoke("rename_family_member", { deviceId: state.family.editingDeviceId, alias });
      document.getElementById("family-alias-dialog").close();
      state.family.editingDeviceId = null;
      showToast("成员备注已更新");
      await loadFamilyOverview(true);
    } catch (err) {
      showToast(`保存备注失败：${err}`);
    }
  });

  document.querySelectorAll(".js-f-preset").forEach((btn) => {
    btn.addEventListener("click", () => {
      document.getElementById("f-basis-label").value = btn.dataset.label;
      document.getElementById("f-basis-g5h").value = btn.dataset.g5h;
      document.getElementById("f-basis-g").value = btn.dataset.g;
      document.getElementById("f-basis-tp5h").value = btn.dataset.tp5h;
      document.getElementById("f-basis-tp").value = btn.dataset.tp;
      document.getElementById("f-basis-hint").textContent = `已填入 ${btn.dataset.label} 参考基准，点击「保存基准」生效。`;
    });
  });

  document.getElementById("btn-f-auto-cal")?.addEventListener("click", autoCalibrateFamilyBasis);

  document.getElementById("family-basis-form")?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const planLabel = document.getElementById("f-basis-label").value.trim() || "Ultra 20x";
    const gemini5hUsd = Number(document.getElementById("f-basis-g5h").value) || 370;
    const geminiWeeklyUsd = Number(document.getElementById("f-basis-g").value) || 1330;
    const thirdParty5hUsd = Number(document.getElementById("f-basis-tp5h").value) || 12.5;
    const thirdPartyWeeklyUsd = Number(document.getElementById("f-basis-tp").value) || 45;
    try {
      const res = await invoke("save_family_quota_basis", {
        planLabel,
        gemini5hUsd,
        geminiWeeklyUsd,
        thirdParty5hUsd,
        thirdPartyWeeklyUsd,
      });
      if (res?.quota_basis) state.family.basis = res.quota_basis;
      document.getElementById("family-basis-dialog").close();
      showToast(`已保存 ${state.family.basis.plan_label} 折算基准`);
      if (state.family.overview) renderFamilyAll(state.family.overview);
    } catch (err) {
      showToast(`保存基准失败：${err}`);
    }
  });

  document.getElementById("family-settings-form")?.addEventListener("submit", async (e) => {
    e.preventDefault();
    const cloudUrl = document.getElementById("fs-url").value.trim();
    const rawPass = document.getElementById("fs-pass").value.trim();
    const syncEnabled = document.getElementById("fs-sync-enabled").checked;
    const memberName = document.getElementById("fs-member-name").value.trim();
    try {
      const cfg = await invoke("save_family_config", {
        cloudUrl,
        adminPass: rawPass ? rawPass : null,
        clearPass: false,
        syncEnabled,
        memberName,
      });
      if (cfg) {
        state.family.config = cfg;
        renderFamilySyncBar(cfg.sync_status);
      }
      document.getElementById("family-settings-dialog").close();
      showToast("家庭组设置已保存");
      if (syncEnabled) triggerFamilySyncNow(true);
      if (state.view === "family") await loadFamilyOverview(true);
    } catch (err) {
      showToast(`保存设置失败：${err}`);
    }
  });

  document.getElementById("btn-fs-clear-pass")?.addEventListener("click", async () => {
    const cfg = state.family.config;
    try {
      const next = await invoke("save_family_config", {
        cloudUrl: cfg?.cloud_url || document.getElementById("fs-url").value.trim(),
        adminPass: null,
        clearPass: true,
        syncEnabled: Boolean(cfg?.sync_enabled),
        memberName: cfg?.member_name || "",
      });
      if (next) state.family.config = next;
      state.family.overview = null;
      document.getElementById("family-settings-dialog").close();
      showToast("已清除本地保存的管理员口令");
      if (state.view === "family") showFamilyPanelMode("auth", "请输入管理员查看口令重新解锁");
    } catch (err) {
      showToast(`操作失败：${err}`);
    }
  });

  document.getElementById("btn-f-delete-confirm")?.addEventListener("click", async () => {
    if (!state.family.deletingDeviceId) return;
    try {
      await invoke("delete_family_member", { deviceId: state.family.deletingDeviceId });
      document.getElementById("family-delete-dialog").close();
      state.family.deletingDeviceId = null;
      showToast("已移除该成员设备的云端记录");
      await loadFamilyOverview(true);
    } catch (err) {
      showToast(`移除失败：${err}`);
    }
  });

  // 导出模态窗
  const exportDlg = document.getElementById("export-dialog");
  wireDialogLightDismiss(exportDlg);
  document.getElementById("btn-export").addEventListener("click", () => {
    const scopeName = state.scope === "tarobird"
      ? "TaroBird 智能体"
      : state.scope === "antigravity"
        ? "仅 Antigravity"
        : "本机全引擎";
    const rangeName = RANGE_LABELS[state.range] || state.range;
    document.getElementById("export-summary-hint").textContent =
      `将按「${scopeName} · ${rangeName}」导出至下载目录并在资源管理器中高亮定位。`;
    exportDlg.showModal();
  });

  document.querySelectorAll("[data-export-fmt]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      exportDlg.close();
      const path = await invoke("export_report", {
        format: btn.dataset.exportFmt,
        scope: state.scope,
        range: state.range,
        botId: state.botId,
      }).catch((e) => {
        showToast(`导出失败：${e}`);
        return null;
      });
      if (path) showToast(`已导出：${path}`);
    });
  });

  // 价格编辑模态窗
  const priceDlg = document.getElementById("price-dialog");
  wireDialogLightDismiss(priceDlg);
  document.getElementById("btn-add-price")?.addEventListener("click", () => openPriceDialog(null));
  document.getElementById("price-form").addEventListener("submit", async (ev) => {
    ev.preventDefault();
    const model = document.getElementById("pf-model").value.trim();
    const input = Number(document.getElementById("pf-input").value) || 0;
    const cached = Number(document.getElementById("pf-cached").value) || 0;
    const output = Number(document.getElementById("pf-output").value) || 0;
    if (!model) return;
    try {
      await invoke("save_custom_price", { model, input, output, cached });
    } catch (e) {
      showToast(`保存单价失败：${e}`);
      return;
    }
    priceDlg.close();
    showToast(`已保存 ${model} 自定义单价`);
    loadPricing();
    loadUsage(true);
  });

  document.querySelectorAll("[data-close-dialog]").forEach((btn) => {
    btn.addEventListener("click", () => {
      document.getElementById(btn.dataset.closeDialog)?.close();
    });
  });

  // 明细检索与分页
  let searchTimer = null;
  document.getElementById("ledger-search").addEventListener("input", (ev) => {
    clearTimeout(searchTimer);
    searchTimer = setTimeout(() => {
      state.ledgerQuery = ev.target.value.trim();
      state.ledgerOffset = 0;
      loadLedger();
    }, 220);
  });
  document.getElementById("btn-prev-page").addEventListener("click", () => {
    state.ledgerOffset = Math.max(0, state.ledgerOffset - state.ledgerLimit);
    loadLedger();
  });
  document.getElementById("btn-next-page").addEventListener("click", () => {
    if (state.ledgerOffset + state.ledgerLimit < state.ledgerTotal) {
      state.ledgerOffset += state.ledgerLimit;
      loadLedger();
    }
  });
}

async function boot() {
  applyTheme(state.theme, false);
  bindEvents();
  if (window.lucide) window.lucide.createIcons();

  if (tauriEvent) {
    tauriEvent.listen("pulse-live", (ev) => {
      if (ev.payload && !document.hidden) renderLive(ev.payload);
    }).catch(() => {});
    tauriEvent.listen("pulse-theme", (ev) => {
      if (ev.payload && ev.payload !== state.theme) applyTheme(String(ev.payload), false);
    }).catch(() => {});
    tauriEvent.listen("pulse-switch-view", (ev) => {
      if (ev.payload && VIEW_META[String(ev.payload)]) switchView(String(ev.payload));
      invoke("get_live_snapshot").then((snap) => {
        if (snap) renderLive(snap);
      }).catch(() => {});
    }).catch(() => {});
    tauriEvent.listen("pulse-family-sync", (ev) => {
      if (ev.payload) renderFamilySyncBar(ev.payload);
    }).catch(() => {});
  }
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) {
      invoke("get_live_snapshot").then((snap) => {
        if (snap) renderLive(snap);
      }).catch(() => {});
      if (state.view === "family") loadFamilyOverview(true);
    }
  });

  const params = new URLSearchParams(window.location.search);
  const initialView = params.get("view");
  const snap = await invoke("get_live_snapshot").catch(() => null);
  if (snap) renderLive(snap);
  if (initialView && VIEW_META[initialView] && initialView !== "usage") {
    switchView(initialView);
  } else {
    await loadUsage(false);
    loadFamilyBadgeSilent();
  }
}

boot();
