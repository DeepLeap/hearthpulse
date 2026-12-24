// Antigravity 算力脉搏（免安装精简版）— 前端交互逻辑

const THEME_KEY = "yuke_agy_pulse_theme";
const ANN_SEEN_KEY = "yuke_agy_pulse_ann_seen";
const DEFAULT_BASIS = {
  plan_label: "Ultra 20x",
  gemini_5h_usd: 370,
  gemini_weekly_usd: 1330,
  third_party_5h_usd: 12.5,
  third_party_weekly_usd: 45,
};
const tauriCore = window.__TAURI__?.core;
const tauriWin = window.__TAURI__?.window;
const tauriEvent = window.__TAURI__?.event;

const state = {
  theme: localStorage.getItem(THEME_KEY) === "dark" ? "dark" : "light",
  collapsed: false,
  tab: "main", // "main" | "timeline" | "family" | "settings"
  range: "h24", // "h5" | "h24" | "d7" | "d30" | "custom"
  source: "antigravity", // "antigravity" | "grok"
  famRange: "h24", // "h5" | "h24" | "today" | "d7" | "d30"
  customStart: "",
  customEnd: "",
  payload: null,
  syncing: false,
  joinOpen: false,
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

function splitCompact(n) {
  const v = Number(n) || 0;
  if (v <= 0) return { num: "0", unit: "tok" };
  if (v < 1000) return { num: String(Math.round(v)), unit: "tok" };
  if (v < 1e6) return { num: (v / 1e3).toFixed(v < 100e3 ? 1 : 0).replace(/\.0$/, ""), unit: "K" };
  if (v < 1e9) return { num: (v / 1e6).toFixed(v < 100e6 ? 2 : 1).replace(/\.0+$/, ""), unit: "M" };
  return { num: (v / 1e9).toFixed(2), unit: "B" };
}

function fmtTok(n) {
  const s = splitCompact(n);
  return s.unit === "tok" ? s.num : `${s.num}${s.unit}`;
}

function fmtUsd(n) {
  const v = Number(n) || 0;
  if (v <= 0) return "$0.00";
  if (v < 0.01) return `$${v.toFixed(4)}`;
  return `$${v.toLocaleString("en-US", { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`;
}

function fmtAgo(ts) {
  if (!ts) return "";
  const diff = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (diff < 25) return "刚刚";
  if (diff < 60) return `${diff}秒前`;
  if (diff < 3600) return `${Math.floor(diff / 60)}分钟前`;
  if (diff < 86400) return `${Math.floor(diff / 3600)}小时前`;
  return `${Math.floor(diff / 86400)}天前`;
}

function fmtQuotaPct(pct) {
  const p = Number(pct) || 0;
  if (p <= 0) return "0%";
  if (p >= 100) return `${(p / 100).toFixed(2).replace(/\.00$/, "")}×`;
  return `${p < 1 ? p.toFixed(2) : p.toFixed(1)}%`;
}

function splitQuotaPct(pct) {
  const p = Number(pct) || 0;
  if (p <= 0) return { val: "0", unit: "%" };
  if (p >= 100) return { val: (p / 100).toFixed(2).replace(/\.00$/, ""), unit: "×" };
  return { val: p < 1 ? p.toFixed(2) : p.toFixed(1), unit: "%" };
}

function quotaLevel(pct) {
  const p = Number(pct) || 0;
  if (p >= 90) return "is-danger";
  if (p >= 65) return "is-warn";
  return "";
}

function isThirdPartyModel(name) {
  const s = String(name || "").toLowerCase();
  return s.includes("claude") || s.includes("gpt") || s.includes("opus") || s.includes("sonnet") || s.includes("haiku");
}

function sanitizeBasis(raw) {
  const gw = Math.max(10, Number(raw?.gemini_weekly_usd) || DEFAULT_BASIS.gemini_weekly_usd);
  const tpw = Math.max(1, Number(raw?.third_party_weekly_usd) || DEFAULT_BASIS.third_party_weekly_usd);
  const g5h = Math.max(5, Number(raw?.gemini_5h_usd) || Math.round((gw / 3.6) * 10) / 10);
  const tp5h = Math.max(0.5, Number(raw?.third_party_5h_usd) || Math.round((tpw / 3.6) * 10) / 10);
  return {
    plan_label: String(raw?.plan_label || DEFAULT_BASIS.plan_label).trim() || DEFAULT_BASIS.plan_label,
    gemini_5h_usd: g5h,
    gemini_weekly_usd: gw,
    third_party_5h_usd: tp5h,
    third_party_weekly_usd: tpw,
  };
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

function applyTheme(theme) {
  state.theme = theme === "dark" ? "dark" : "light";
  try {
    localStorage.setItem(THEME_KEY, state.theme);
  } catch (_) {}
  document.documentElement.setAttribute("data-theme", state.theme);
  document.documentElement.classList.toggle("dark", state.theme === "dark");
  const m = document.querySelector('meta[name="color-scheme"]');
  if (m) m.setAttribute("content", state.theme);
  document.querySelectorAll("[data-set-theme]").forEach((btn) => {
    btn.classList.toggle("is-active", btn.dataset.setTheme === state.theme);
  });
}

function setTab(nextTab) {
  state.tab = state.tab === nextTab && nextTab !== "main" ? "main" : nextTab;
  document.getElementById("pane-main").hidden = state.tab !== "main";
  document.getElementById("pane-family").hidden = state.tab !== "family";
  document.getElementById("pane-timeline").hidden = state.tab !== "timeline";
  document.getElementById("pane-settings").hidden = state.tab !== "settings";
  document.getElementById("btn-family").classList.toggle("is-active", state.tab === "family");
  document.getElementById("btn-timeline").classList.toggle("is-active", state.tab === "timeline");
  document.getElementById("btn-settings").classList.toggle("is-active", state.tab === "settings");
}

async function setCollapsed(collapsed) {
  state.collapsed = collapsed;
  document.getElementById("app-shell").setAttribute("data-mode", collapsed ? "collapsed" : "expanded");
  document.getElementById("view-collapsed").hidden = !collapsed;
  document.getElementById("view-expanded").hidden = collapsed;
  await invoke("set_collapsed", { collapsed }).catch(() => {});
}

function getLocalDateOffset(daysOffset) {
  const d = new Date(Date.now() + daysOffset * 86400 * 1000);
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, "0");
  const day = String(d.getDate()).padStart(2, "0");
  return `${y}-${m}-${day}`;
}

function ensureCustomDates() {
  const sInp = document.getElementById("custom-start");
  const eInp = document.getElementById("custom-end");
  const today = getLocalDateOffset(0);
  const minD = getLocalDateOffset(-29);
  if (!state.customEnd) state.customEnd = today;
  if (!state.customStart) state.customStart = getLocalDateOffset(-2);
  if (sInp) {
    sInp.min = minD;
    sInp.max = today;
    if (!sInp.value) sInp.value = state.customStart;
  }
  if (eInp) {
    eInp.min = minD;
    eInp.max = today;
    if (!eInp.value) eInp.value = state.customEnd;
  }
  let start = state.customStart || today;
  let end = state.customEnd || today;
  if (start > end) {
    const tmp = start;
    start = end;
    end = tmp;
  }
  return { start, end };
}

function calcGrokPeriod(tel) {
  const grok = tel.grok || {};
  const range = state.range;
  const pick = (period, models, label, shortLabel) => ({
    label,
    shortLabel,
    total_tokens: Number(period?.total_tokens) || 0,
    input_tokens: Number(period?.input_tokens) || 0,
    output_tokens: Number(period?.output_tokens) || 0,
    cached_tokens: Number(period?.cached_tokens) || 0,
    requests: Number(period?.requests) || 0,
    cost_usd: Number(period?.cost_usd) || 0,
    gUsd: 0,
    tpUsd: 0,
    models: models || [],
    isCustom: false,
    grok: true,
    note: grok.source_note || "",
  });
  if (range === "h5") return pick(grok.h5, grok.models_5h, "近 5 小时", "近 5h");
  if (range === "d7") return pick(grok.d7, grok.models_7d, "近 7 天", "近 7 天");
  if (range === "d30") return pick(grok.d30, grok.models_30d, "近 30 天", "近 30 天");
  if (range === "custom") {
    const custom = calcCustomPeriod({ daily_30d: grok.daily_30d || [] });
    custom.models = [];
    custom.grok = true;
    custom.note = grok.source_note || "";
    return custom;
  }
  return pick(grok.h24 || grok.today, grok.models_24h || grok.models_today, "近 24 小时", "近 24h");
}

function calcClientPeriod(tel) {
  const pools = tel.pool_usage || {};
  const range = state.range;

  if (range === "h5") {
    const p = tel.h5 || {};
    const bp = pools.h5 || {};
    return {
      label: "近 5 小时",
      shortLabel: "近 5h",
      total_tokens: Number(p.total_tokens) || 0,
      input_tokens: Number(p.input_tokens) || 0,
      output_tokens: Number(p.output_tokens) || 0,
      cached_tokens: Number(p.cached_tokens) || 0,
      requests: Number(p.requests) || 0,
      cost_usd: Number(p.cost_usd) || 0,
      gUsd: Number(bp.gemini_usd) || 0,
      tpUsd: Number(bp.third_party_usd) || 0,
      models: tel.models_5h || [],
      isCustom: false,
    };
  }
  if (range === "h24") {
    const p = tel.h24 || tel.today || {};
    const bp = pools.h24 || pools.today || {};
    const gUsd = Number(bp.gemini_usd) || (Number(bp.third_party_usd) ? 0 : Number(p.cost_usd) || 0);
    return {
      label: "近 24 小时",
      shortLabel: "近 24h",
      total_tokens: Number(p.total_tokens) || 0,
      input_tokens: Number(p.input_tokens) || 0,
      output_tokens: Number(p.output_tokens) || 0,
      cached_tokens: Number(p.cached_tokens) || 0,
      requests: Number(p.requests) || 0,
      cost_usd: Number(p.cost_usd) || 0,
      gUsd,
      tpUsd: Number(bp.third_party_usd) || 0,
      models: tel.models_24h || tel.models_today || [],
      isCustom: false,
    };
  }
  if (range === "d7") {
    const p = tel.d7 || {};
    const bp = pools.d7 || {};
    const fb = splitModelsCost(tel.models_7d);
    const hasBp = (Number(bp.gemini_usd) || 0) + (Number(bp.third_party_usd) || 0) > 0;
    return {
      label: "近 7 天",
      shortLabel: "近 7 天",
      total_tokens: Number(p.total_tokens) || 0,
      input_tokens: Number(p.input_tokens) || 0,
      output_tokens: Number(p.output_tokens) || 0,
      cached_tokens: Number(p.cached_tokens) || 0,
      requests: Number(p.requests) || 0,
      cost_usd: Number(p.cost_usd) || 0,
      gUsd: hasBp ? Number(bp.gemini_usd) || 0 : fb.gUsd,
      tpUsd: hasBp ? Number(bp.third_party_usd) || 0 : fb.tpUsd,
      models: tel.models_7d || [],
      isCustom: false,
    };
  }
  if (range === "d30") {
    const p = tel.d30 || {};
    const bp = pools.d30 || {};
    const gUsd = Number(bp.gemini_usd) || (Number(bp.third_party_usd) ? 0 : Number(p.cost_usd) || 0);
    return {
      label: "近 30 天",
      shortLabel: "近 30 天",
      total_tokens: Number(p.total_tokens) || 0,
      input_tokens: Number(p.input_tokens) || 0,
      output_tokens: Number(p.output_tokens) || 0,
      cached_tokens: Number(p.cached_tokens) || 0,
      requests: Number(p.requests) || 0,
      cost_usd: Number(p.cost_usd) || 0,
      gUsd,
      tpUsd: Number(bp.third_party_usd) || 0,
      models: tel.models_30d || [],
      isCustom: false,
    };
  }

  const { start, end } = ensureCustomDates();
  const shortLabel = start === end ? start.slice(5) : `${start.slice(5)}~${end.slice(5)}`;
  const days = Array.isArray(tel.daily_30d) ? tel.daily_30d : (Array.isArray(tel.daily_14d) ? tel.daily_14d : []);
  let totTok = 0, inp = 0, out = 0, cac = 0, reqs = 0, cost = 0, gUsd = 0, tpUsd = 0, dayCount = 0;
  for (const d of days) {
    const dk = String(d?.date || "");
    if (!dk || dk < start || dk > end) continue;
    dayCount++;
    totTok += Number(d.total_tokens) || 0;
    inp += Number(d.input_tokens) || 0;
    out += Number(d.output_tokens) || 0;
    cac += Number(d.cached_tokens) || 0;
    reqs += Number(d.requests) || 0;
    const dc = Number(d.cost_usd) || 0;
    cost += dc;
    if (typeof d.gemini_usd === "number" || typeof d.third_party_usd === "number") {
      gUsd += Number(d.gemini_usd) || 0;
      tpUsd += Number(d.third_party_usd) || 0;
    } else {
      gUsd += dc;
    }
  }
  return {
    label: start === end ? start : shortLabel,
    shortLabel,
    dayCount,
    total_tokens: totTok,
    input_tokens: inp,
    output_tokens: out,
    cached_tokens: cac,
    requests: reqs,
    cost_usd: cost,
    gUsd,
    tpUsd,
    models: [],
    isCustom: true,
  };
}

function render(payload) {
  if (!payload || !payload.telemetry) return;
  state.payload = payload;
  const tel = payload.telemetry;
  const sync = payload.sync || {};
  const today = tel.today || {};

  // 顶栏来源副标
  const srcs = Array.isArray(tel.app_sources) && tel.app_sources.length
    ? `数据源：${tel.app_sources.join(" / ")}`
    : "暂未检测到本地 Antigravity 日志";
  const grokReady = Boolean(tel.grok?.available);
  document.getElementById("hdr-sources").textContent = grokReady ? `${srcs} · Grok` : srcs;

  // 1. 按所选周期渲染折算 5 小时 & 每周额度（不展示官方剩余百分比）
  const basis = sanitizeBasis(payload.quota_basis);
  const agPm = calcClientPeriod(tel);
  const grokView = state.source === "grok";
  const pm = grokView ? calcGrokPeriod(tel) : agPm;

  const g5hPct = (pm.gUsd / basis.gemini_5h_usd) * 100;
  const gWeekPct = (pm.gUsd / basis.gemini_weekly_usd) * 100;
  const tp5hPct = (pm.tpUsd / basis.third_party_5h_usd) * 100;
  const tpWeekPct = (pm.tpUsd / basis.third_party_weekly_usd) * 100;

  const qPill = document.getElementById("quota-pill");
  const qList = document.getElementById("quota-list");
  if (grokView) {
    qPill.textContent = `Grok · ${pm.shortLabel}`;
    qPill.className = "mini-pill";
    qPill.title = pm.note || "";
    qList.innerHTML = `<div class="quota-empty">${esc(pm.note || "Grok 本地日志只记录 Token，不含套餐剩余额度")}</div>`;
  } else {
  qPill.textContent = `${basis.plan_label} · ${pm.shortLabel}`;
  qPill.className = "mini-pill is-ok";
  qPill.title = `100% 满额参考：Gemini 5h $${basis.gemini_5h_usd} / 周 $${basis.gemini_weekly_usd} · Claude 5h $${basis.third_party_5h_usd} / 周 $${basis.third_party_weekly_usd}`;

  const qRows = [
    { name: "Gemini · 5 小时额度", pct: g5hPct, sub: `${pm.shortLabel} ${fmtUsd(pm.gUsd)}` },
    { name: "Gemini · 每周额度", pct: gWeekPct, sub: `${pm.shortLabel} ${fmtUsd(pm.gUsd)}` },
    { name: "Claude / GPT · 5 小时额度", pct: tp5hPct, sub: `${pm.shortLabel} ${fmtUsd(pm.tpUsd)}` },
    { name: "Claude / GPT · 每周额度", pct: tpWeekPct, sub: `${pm.shortLabel} ${fmtUsd(pm.tpUsd)}` },
  ];
  qList.innerHTML = qRows
    .map((r) => {
      const lvl = quotaLevel(r.pct);
      const barW = Math.min(100, r.pct > 0 ? Math.max(2, r.pct) : 0);
      return `
        <div class="quota-item" title="${esc(`${r.name} · 约占 ${r.pct.toFixed(1)}%`)}">
          <div class="quota-top">
            <span class="quota-name">${esc(r.name)}</span>
            <span class="quota-right tabular">
              <span class="quota-reset">${esc(r.sub)}</span>
              <span class="quota-pct ${lvl}">${fmtQuotaPct(r.pct)}</span>
            </span>
          </div>
          <div class="bar-track"><div class="bar-fill ${lvl}" style="width:${barW.toFixed(1)}%"></div></div>
        </div>`;
    })
    .join("");
  }

  // 2. 渲染所选周期 Token 消耗
  const rPill = document.getElementById("u-range-pill");
  if (rPill) rPill.textContent = pm.label;
  const sp = splitCompact(pm.total_tokens);
  document.getElementById("u-total-num").textContent = sp.num;
  document.getElementById("u-total-unit").textContent = sp.unit;
  document.getElementById("u-cost").textContent = fmtUsd(pm.cost_usd);
  const cycleUltraSummary = grokView
    ? "本地 Token"
    : `周额 ${fmtQuotaPct(gWeekPct)}${tpWeekPct >= 0.1 ? ` / C ${fmtQuotaPct(tpWeekPct)}` : ""}`;
  document.getElementById("u-reqs").textContent = `${pm.requests} 轮 · ${cycleUltraSummary}`;

  const cached = pm.cached_tokens;
  const inp = pm.input_tokens;
  const out = pm.output_tokens;
  const sum3 = cached + inp + out;
  const pC = sum3 > 0 ? (cached / sum3) * 100 : 0;
  const pI = sum3 > 0 ? (inp / sum3) * 100 : 0;
  const pO = sum3 > 0 ? (out / sum3) * 100 : 0;

  document.getElementById("u-seg-cache").style.width = `${pC.toFixed(1)}%`;
  document.getElementById("u-seg-input").style.width = `${pI.toFixed(1)}%`;
  document.getElementById("u-seg-output").style.width = `${pO.toFixed(1)}%`;
  document.getElementById("u-leg-cache").textContent = `缓存 ${fmtTok(cached)}`;
  document.getElementById("u-leg-input").textContent = `输入 ${fmtTok(inp)}`;
  document.getElementById("u-leg-output").textContent = `输出 ${fmtTok(out)}`;

  // 收起态胶囊始终显示 Antigravity 家庭额度，不把 Grok Token 折进共享额度池
  const agCached = agPm.cached_tokens;
  const agInp = agPm.input_tokens;
  const agOut = agPm.output_tokens;
  const agSum = agCached + agInp + agOut;
  document.getElementById("cap-seg-cache").style.width = `${(agSum > 0 ? (agCached / agSum) * 100 : 0).toFixed(1)}%`;
  document.getElementById("cap-seg-input").style.width = `${(agSum > 0 ? (agInp / agSum) * 100 : 0).toFixed(1)}%`;
  document.getElementById("cap-seg-output").style.width = `${(agSum > 0 ? (agOut / agSum) * 100 : 0).toFixed(1)}%`;

  const agG5hPct = (agPm.gUsd / basis.gemini_5h_usd) * 100;
  const agGWeekPct = (agPm.gUsd / basis.gemini_weekly_usd) * 100;
  const agTp5hPct = (agPm.tpUsd / basis.third_party_5h_usd) * 100;
  const agTpWeekPct = (agPm.tpUsd / basis.third_party_weekly_usd) * 100;
  const useTp5h = agG5hPct === 0 && agTp5hPct > 0;
  const cap5hPct = useTp5h ? agTp5hPct : agG5hPct;
  const cap5hSp = splitQuotaPct(cap5hPct);
  const capLeftVal = document.getElementById("cap-left-val");
  document.getElementById("cap-left-label").textContent = `${agPm.shortLabel} ${useTp5h ? "C 5h额" : "5h额"}`;
  capLeftVal.textContent = cap5hSp.val;
  capLeftVal.className = quotaLevel(cap5hPct);
  document.getElementById("cap-left-unit").textContent = cap5hSp.unit;

  const useTpWeek = agGWeekPct === 0 && agTpWeekPct > 0;
  const capWeekPct = useTpWeek ? agTpWeekPct : agGWeekPct;
  const capRightVal = document.getElementById("cap-right-val");
  document.getElementById("cap-right-label").textContent = `${agPm.shortLabel} ${useTpWeek ? "C 周额" : "周额"}`;
  capRightVal.textContent = fmtQuotaPct(capWeekPct);
  capRightVal.className = `capsule-cost tabular ${quotaLevel(capWeekPct)}`.trim();

  // 模型排行
  const mList = document.getElementById("model-list");
  if (pm.isCustom) {
    mList.innerHTML = `
      <div class="m-row tabular">
        <span class="m-row-name">已选 ${pm.dayCount || 0} 天双池分布</span>
        <span class="m-row-val">G ${fmtUsd(pm.gUsd)} / C ${fmtUsd(pm.tpUsd)}</span>
      </div>`;
  } else if (Array.isArray(pm.models) && pm.models.length) {
    mList.innerHTML = pm.models
      .slice(0, 3)
      .map(
        (m) => `
        <div class="m-row tabular">
          <span class="m-row-name">${esc(m.display_name || m.model)}</span>
          <span class="m-row-val">${fmtTok(m.total_tokens)} · ${Math.round((m.share || 0) * 100)}%</span>
        </div>`
      )
      .join("");
  } else {
    mList.innerHTML = `<div class="m-row"><span class="m-row-name">当前周期暂无模型调用记录</span></div>`;
  }

  // 2.5 渲染分时段明细面板
  const hrs = Array.isArray(tel.hourly_today) && tel.hourly_today.length === 24 ? tel.hourly_today : [];
  const maxH = Math.max(...hrs.map((h) => h.total_tokens || 0), 1);
  const hBox = document.getElementById("tl-hourly-bars");
  if (hBox) {
    hBox.innerHTML = hrs
      .map((h) => {
        const pct = h.total_tokens > 0 ? Math.max(16, Math.round((h.total_tokens / maxH) * 100)) : 10;
        return `<div class="tl-h-col${h.total_tokens > 0 ? " has-val" : ""}" style="height:${pct}%" title="${esc(`今日 ${h.hour} · ${fmtTok(h.total_tokens)} tok · ${fmtUsd(h.cost_usd)} · ${h.requests || 0} 轮`)}"></div>`;
      })
      .join("");
  }
  const tlSum = document.getElementById("tl-today-sum");
  if (tlSum) tlSum.textContent = `今日 ${fmtTok(today.total_tokens || 0)}`;

  const slotBox = document.getElementById("tl-slot-list");
  if (slotBox) {
    const slots = Array.isArray(tel.recent_timeline) ? tel.recent_timeline : [];
    const todayDate = today.date || "";
    if (slots.length) {
      slotBox.innerHTML = slots
        .slice(0, 20)
        .map((s) => {
          const dayTag = s.date === todayDate ? "今天" : String(s.date || "").slice(5);
          const span = s.start_label === s.end_label ? s.start_label : `${s.start_label}–${s.end_label}`;
          return `
            <div class="tl-slot-item tabular">
              <div class="tl-slot-left">
                <span class="tl-slot-time">${esc(`${dayTag} ${span}`)}</span>
                <span class="tl-slot-sub">${esc(s.display_name || s.model)} · ${s.requests || 0} 轮</span>
              </div>
              <div class="tl-slot-right">
                <span class="tl-slot-tok">${fmtTok(s.total_tokens)}</span>
                <span class="tl-slot-cost">${fmtUsd(s.cost_usd)}</span>
              </div>
            </div>`;
        })
        .join("");
    } else {
      slotBox.innerHTML = `<div class="quota-empty">近期暂无分时段调用记录</div>`;
    }
  }

  // 3. 底部透明云端同步条
  const sDot = document.getElementById("sync-dot");
  const sTxt = document.getElementById("sync-text");
  const sName = document.getElementById("sync-name");
  const sBadge = document.getElementById("set-sync-badge");

  if (sync.state === "ok") {
    sDot.className = "sync-dot is-ok";
    const ago = fmtAgo(sync.last_sync_ts);
    sTxt.textContent = ago ? `家庭组已同步 · ${ago}` : "家庭组已同步";
    sBadge.textContent = "已连接";
    sBadge.className = "mini-pill is-ok";
  } else if (sync.state === "error") {
    sDot.className = "sync-dot is-err";
    sTxt.textContent = sync.message || "云端同步失败";
    sBadge.textContent = "同步异常";
    sBadge.className = "mini-pill";
  } else if (sync.state === "unconfigured") {
    sDot.className = "sync-dot";
    sTxt.textContent = "未接入家庭组 · 点此输入邀请码";
    sBadge.textContent = "未配置";
    sBadge.className = "mini-pill";
  } else {
    sDot.className = "sync-dot is-warn";
    sTxt.textContent = sync.message || "正在同步家庭组云端...";
    sBadge.textContent = "同步中";
    sBadge.className = "mini-pill";
  }

  const shownName = sync.member_name || sync.username || sync.hostname || "未命名";
  sName.textContent = shownName;

  // 填充昵称输入框（不覆盖正在聚焦输入的框）
  const nameInp = document.getElementById("inp-member-name");
  if (document.activeElement !== nameInp && nameInp.value === "") {
    nameInp.value = sync.member_name || "";
  }

  renderFamily(payload);
  renderAnnouncement(payload);
  renderUpdateAndJoin(payload);
}

function setMsg(id, text, kind) {
  const el = document.getElementById(id);
  if (!el) return;
  el.textContent = text || "";
  el.className = `upd-msg${kind ? ` is-${kind}` : ""}`;
}

function renderUpdateAndJoin(payload) {
  const upd = payload?.update;
  const sync = payload?.sync || {};
  document.getElementById("upd-version-pill").textContent = `当前 v${payload?.client_version || "--"}`;
  const status = document.getElementById("upd-status");
  const notes = document.getElementById("upd-notes");
  const actions = document.getElementById("upd-actions");
  const strip = document.getElementById("upd-strip");
  const hasUpd = !!(upd && upd.version);
  status.textContent = hasUpd ? `发现新版本 v${upd.version}` : (sync.state === "ok" ? "已是最新版本" : "同步后自动检查更新");
  status.classList.toggle("is-new", hasUpd);
  notes.hidden = !(hasUpd && upd.notes);
  notes.textContent = hasUpd ? String(upd.notes || "") : "";
  actions.hidden = !hasUpd;
  strip.hidden = !hasUpd;
  if (hasUpd) document.getElementById("upd-strip-text").textContent = `发现新版本 v${upd.version}，点一下即可更新`;
  document.getElementById("set-badge").hidden = !hasUpd;

  // 未接入时展开邀请码表单；已接入时收起，可点「更换家庭组」展开
  const unconfigured = sync.state === "unconfigured";
  document.getElementById("join-title").textContent = unconfigured ? "接入家庭组" : "家庭组接入";
  document.getElementById("btn-join-toggle").hidden = unconfigured;
  if (unconfigured) document.getElementById("join-form").hidden = false;
  else if (!state.joinOpen) document.getElementById("join-form").hidden = true;
}

async function doApplyUpdate() {
  const btn = document.getElementById("btn-apply-update");
  if (btn.disabled) return;
  btn.disabled = true;
  btn.textContent = "正在下载并替换...";
  setMsg("upd-msg", "下载完成后会自动重启到新版本，请稍候", "");
  try {
    await invoke("apply_update");
    setMsg("upd-msg", "更新完成，正在重启...", "ok");
  } catch (err) {
    setMsg("upd-msg", String(err || "更新失败"), "err");
    btn.disabled = false;
    btn.textContent = "重新尝试更新";
  }
}

async function doJoinFamily() {
  const code = document.getElementById("inp-invite").value.trim();
  if (!code) {
    setMsg("join-msg", "请先粘贴邀请码", "err");
    return;
  }
  setMsg("join-msg", "正在接入并同步...", "");
  try {
    const payload = await invoke("join_family", { code });
    if (payload) render(payload);
    const ok = payload?.sync?.state === "ok";
    setMsg("join-msg", ok ? "接入成功，已同步到家庭组" : (payload?.sync?.message || "已保存，稍后自动重试同步"), ok ? "ok" : "");
    document.getElementById("inp-invite").value = "";
    state.joinOpen = false;
  } catch (err) {
    setMsg("join-msg", String(err || "接入失败"), "err");
  }
}

function annSeenTs() {
  try {
    return Number(localStorage.getItem(ANN_SEEN_KEY)) || 0;
  } catch (_) {
    return 0;
  }
}

function markAnnouncementSeen() {
  const ann = state.payload?.family?.announcement;
  if (!ann?.text || !ann.updated_at) return;
  try {
    localStorage.setItem(ANN_SEEN_KEY, String(ann.updated_at));
  } catch (_) {}
  renderAnnouncement(state.payload);
}

function renderAnnouncement(payload) {
  const ann = payload?.family?.announcement || {};
  const text = String(ann.text || "").trim();
  const unread = !!text && Number(ann.updated_at || 0) > annSeenTs();
  const strip = document.getElementById("ann-strip");
  const card = document.getElementById("fam-ann-card");
  if (strip) {
    strip.hidden = !text;
    document.getElementById("ann-strip-text").textContent = text.replace(/\s*\n\s*/g, " ");
    document.getElementById("ann-strip-new").hidden = !unread;
  }
  if (card) {
    card.hidden = !text;
    document.getElementById("fam-ann-body").textContent = text;
    const ago = fmtAgo(ann.updated_at);
    document.getElementById("fam-ann-time").textContent = ago ? `发布于 ${ago}` : "--";
  }
  const badge = document.getElementById("fam-badge");
  if (badge) badge.hidden = !unread;
  // 正在看家庭面板时，新公告到达即视为已读
  if (unread && state.tab === "family" && !state.collapsed && !document.hidden) {
    try {
      localStorage.setItem(ANN_SEEN_KEY, String(ann.updated_at));
    } catch (_) {}
    if (strip) document.getElementById("ann-strip-new").hidden = true;
    if (badge) badge.hidden = true;
  }
}

const FAM_RANGE_LABEL = { h5: "近 5 小时", h24: "近 24 小时", today: "今日", d7: "近 7 天", d30: "近 30 天" };

function famQuotaHint(range, p, basis) {
  const g = Number(p?.gemini_usd) || 0;
  const tp = Number(p?.third_party_usd) || 0;
  if (range === "d30" || (g <= 0 && tp <= 0)) return "";
  const is5h = range === "h5";
  const useTp = g <= 0 && tp > 0;
  const base = is5h
    ? (useTp ? basis.third_party_5h_usd : basis.gemini_5h_usd)
    : (useTp ? basis.third_party_weekly_usd : basis.gemini_weekly_usd);
  const pct = ((useTp ? tp : g) / base) * 100;
  return `${useTp ? "C " : ""}${is5h ? "5h额" : "周额"} ${fmtQuotaPct(pct)}`;
}

function renderFamily(payload) {
  const fam = payload?.family;
  const sync = payload?.sync || {};
  const emptyCard = document.getElementById("fam-empty");
  const content = document.getElementById("fam-content");
  if (!emptyCard || !content) return;

  if (!fam || !Array.isArray(fam.members) || !fam.members.length) {
    emptyCard.hidden = false;
    content.hidden = true;
    document.getElementById("fam-empty-text").textContent =
      sync.state === "unconfigured"
        ? "还没有接入家庭组。请在右上角「设置」里粘贴管理员发给你的邀请码。"
        : sync.state === "error"
          ? `暂时连不上家庭组云端（${sync.message || "网络异常"}），恢复后会自动拉取。`
          : "正在从家庭组云端拉取汇总，首次同步完成后即可看到全家用量。";
    return;
  }
  emptyCard.hidden = true;
  content.hidden = false;

  const range = FAM_RANGE_LABEL[state.famRange] ? state.famRange : "h24";
  const label = FAM_RANGE_LABEL[range];
  const basis = sanitizeBasis(payload.quota_basis);
  const tot = fam.totals?.[range] || {};

  // 1. 家庭合计
  document.getElementById("fam-total-title").textContent = `家庭合计 · ${label}`;
  const sp = splitCompact(tot.total_tokens);
  document.getElementById("fam-total-num").textContent = sp.num;
  document.getElementById("fam-total-unit").textContent = sp.unit;
  document.getElementById("fam-total-cost").textContent = fmtUsd(tot.cost_usd);
  document.getElementById("fam-total-reqs").textContent = `${Number(tot.requests) || 0} 轮 · ${fam.members.length} 台设备`;
  document.getElementById("fam-pool-line").textContent =
    `Gemini ${fmtUsd(tot.gemini_usd)} · Claude / GPT ${fmtUsd(tot.third_party_usd)}`;
  document.getElementById("fam-online-pill").textContent =
    `${Number(fam.online_count) || 0} / ${Number(fam.member_count) || fam.members.length} 在线`;
  const ago = fmtAgo(fam.generated_at);
  const stale = sync.state === "error" ? "（缓存）" : "";
  document.getElementById("fam-updated-pill").textContent = ago ? `更新于 ${ago}${stale}` : "--";

  // 2. 成员排行
  const totalTok = Math.max(1, Number(tot.total_tokens) || 0);
  const members = fam.members.slice().sort((a, b) => {
    const d = (Number(b?.[range]?.total_tokens) || 0) - (Number(a?.[range]?.total_tokens) || 0);
    return d !== 0 ? d : Number(!!b.is_self) - Number(!!a.is_self);
  });
  const maxTok = Math.max(1, ...members.map((m) => Number(m?.[range]?.total_tokens) || 0));
  document.getElementById("fam-member-list").innerHTML = members
    .map((m, i) => {
      const p = m?.[range] || {};
      const tok = Number(p.total_tokens) || 0;
      const share = (tok / totalTok) * 100;
      const barW = tok > 0 ? Math.max(2, (tok / maxTok) * 100) : 0;
      const seen = m.is_online ? "在线" : (fmtAgo(m.last_sync_at) ? `${fmtAgo(m.last_sync_at)}同步` : "未同步");
      const sub = [
        tok > 0 ? `占家庭 ${share < 10 ? share.toFixed(1) : share.toFixed(0)}%` : "暂无用量",
        famQuotaHint(range, p, basis),
        seen,
        m.top_model || "",
      ].filter(Boolean).join(" · ");
      return `
        <div class="fam-row${m.is_self ? " is-self" : ""}">
          <div class="fam-row-top tabular">
            <span class="fam-rank">${i + 1}</span>
            <span class="fam-dot${m.is_online ? " is-online" : ""}" aria-hidden="true"></span>
            <span class="fam-name" title="${esc(m.name)}">${esc(m.name)}</span>
            ${m.is_self ? '<span class="fam-self-tag">我</span>' : ""}
            <span class="fam-val">${fmtTok(tok)} · ${fmtUsd(p.cost_usd)}</span>
          </div>
          <div class="bar-track is-thin"><div class="bar-fill" style="width:${barW.toFixed(1)}%"></div></div>
          <div class="fam-row-sub tabular" title="${esc(sub)}">${esc(sub)}</div>
        </div>`;
    })
    .join("");

  // 3. 近 14 天趋势
  const days = Array.isArray(fam.daily) ? fam.daily : [];
  const maxD = Math.max(1, ...days.map((d) => Number(d.total_tokens) || 0));
  let sumD = 0;
  document.getElementById("fam-daily-bars").innerHTML = days
    .map((d, i) => {
      const t = Number(d.total_tokens) || 0;
      sumD += t;
      const pct = t > 0 ? Math.max(12, Math.round((t / maxD) * 100)) : 8;
      const cls = `tl-h-col${t > 0 ? " has-val" : ""}${i === days.length - 1 ? " is-today" : ""}`;
      return `<div class="${cls}" style="height:${pct}%" title="${esc(`${d.date} · ${fmtTok(t)} tok · ${fmtUsd(d.cost_usd)}`)}"></div>`;
    })
    .join("");
  const axis = document.getElementById("fam-daily-axis");
  if (days.length) {
    const mid = days[Math.floor(days.length / 2)];
    axis.innerHTML = `<span>${esc(days[0].label || "")}</span><span>${esc(mid?.label || "")}</span><span>今天</span>`;
  } else {
    axis.innerHTML = "";
  }
  document.getElementById("fam-daily-sum").textContent = `14 天 ${fmtTok(sumD)}`;

  // 4. 主力模型
  const models = Array.isArray(fam.models) ? fam.models : [];
  const modelSum = Math.max(1, models.reduce((s, m) => s + (Number(m.total_tokens) || 0), 0));
  document.getElementById("fam-model-list").innerHTML = models.length
    ? models
        .map(
          (m) => `
        <div class="m-row tabular">
          <span class="m-row-name">${esc(m.model)}</span>
          <span class="m-row-val">${fmtTok(m.total_tokens)} · ${Math.round(((Number(m.total_tokens) || 0) / modelSum) * 100)}% · ${fmtUsd(m.cost_usd)}</span>
        </div>`
        )
        .join("")
    : `<div class="m-row"><span class="m-row-name">近 7 天暂无模型调用记录</span></div>`;
}

async function doRefreshAndSync() {
  if (state.syncing) return;
  state.syncing = true;
  const btn = document.getElementById("btn-refresh");
  btn.classList.add("is-spinning");
  try {
    const payload = await invoke("refresh_and_sync");
    if (payload) render(payload);
  } finally {
    state.syncing = false;
    btn.classList.remove("is-spinning");
  }
}

function bindEvents() {
  document.querySelectorAll("[data-drag-region]").forEach((el) => {
    el.addEventListener("mousedown", (e) => {
      if (e.button !== 0) return;
      if (e.target.closest("button, input, summary, a")) return;
      tauriWin?.getCurrentWindow().startDragging().catch(() => {});
    });
  });

  document.getElementById("btn-collapse").addEventListener("click", () => setCollapsed(true));
  document.getElementById("btn-cap-expand").addEventListener("click", () => setCollapsed(false));
  document.getElementById("btn-expand-corner").addEventListener("click", () => setCollapsed(false));
  document.getElementById("btn-hide").addEventListener("click", () => invoke("hide_window"));
  document.getElementById("btn-refresh").addEventListener("click", doRefreshAndSync);
  document.getElementById("btn-family").addEventListener("click", () => {
    setTab("family");
    if (state.tab === "family") markAnnouncementSeen();
    // 家庭数据超过 90 秒未更新时，打开面板顺手拉一次最新汇总
    const fam = state.payload?.family;
    const age = fam?.generated_at ? Date.now() - fam.generated_at : Infinity;
    if (state.tab === "family" && age > 90_000 && state.payload?.sync?.state !== "unconfigured") {
      doRefreshAndSync();
    }
  });
  document.getElementById("fam-range-tabs").addEventListener("click", (e) => {
    const btn = e.target.closest("[data-fam-range]");
    if (!btn) return;
    state.famRange = btn.dataset.famRange;
    document.querySelectorAll("#fam-range-tabs .seg-btn").forEach((b) => {
      b.classList.toggle("is-active", b === btn);
    });
    if (state.payload) renderFamily(state.payload);
  });
  document.getElementById("btn-timeline").addEventListener("click", () => setTab("timeline"));
  document.getElementById("btn-tl-back").addEventListener("click", () => setTab("main"));
  document.getElementById("btn-settings").addEventListener("click", () => setTab("settings"));
  document.getElementById("btn-sync-strip").addEventListener("click", () => setTab("settings"));
  document.getElementById("upd-strip").addEventListener("click", () => setTab("settings"));
  document.getElementById("btn-apply-update").addEventListener("click", doApplyUpdate);
  document.getElementById("btn-join").addEventListener("click", doJoinFamily);
  document.getElementById("btn-join-toggle").addEventListener("click", () => {
    state.joinOpen = !state.joinOpen;
    document.getElementById("join-form").hidden = !state.joinOpen;
  });
  document.getElementById("ann-strip").addEventListener("click", () => {
    setTab("family");
    markAnnouncementSeen();
    document.getElementById("pane-family").scrollTop = 0;
  });
  document.getElementById("btn-back-main").addEventListener("click", () => setTab("main"));
  document.getElementById("btn-quit-app").addEventListener("click", () => invoke("quit_app"));

  document.getElementById("source-tabs")?.addEventListener("click", (e) => {
    const btn = e.target.closest("[data-source]");
    if (!btn) return;
    state.source = btn.dataset.source === "grok" ? "grok" : "antigravity";
    document.querySelectorAll("#source-tabs .seg-btn").forEach((b) => {
      b.classList.toggle("is-active", b === btn);
    });
    if (state.payload) render(state.payload);
  });

  document.getElementById("range-tabs").addEventListener("click", (e) => {
    const btn = e.target.closest("[data-range]");
    if (!btn) return;
    state.range = btn.dataset.range;
    document.querySelectorAll("#range-tabs .seg-btn").forEach((b) => {
      b.classList.toggle("is-active", b === btn);
    });
    const bar = document.getElementById("custom-range-bar");
    if (bar) {
      bar.hidden = state.range !== "custom";
      if (state.range === "custom") ensureCustomDates();
    }
    if (state.payload) render(state.payload);
  });

  document.getElementById("custom-start")?.addEventListener("change", (e) => {
    state.customStart = e.target.value;
    if (state.payload && state.range === "custom") render(state.payload);
  });

  document.getElementById("custom-end")?.addEventListener("change", (e) => {
    state.customEnd = e.target.value;
    if (state.payload && state.range === "custom") render(state.payload);
  });

  document.querySelectorAll("[data-set-theme]").forEach((btn) => {
    btn.addEventListener("click", () => applyTheme(btn.dataset.setTheme));
  });

  document.getElementById("chk-on-top").addEventListener("change", (e) => {
    invoke("set_always_on_top", { onTop: e.target.checked }).catch(() => {});
  });

  document.getElementById("btn-save-name").addEventListener("click", async () => {
    const name = document.getElementById("inp-member-name").value.trim();
    const payload = await invoke("save_member_name", { name }).catch(() => null);
    if (payload) {
      render(payload);
      setTab("main");
    }
  });

  tauriEvent?.listen("agy-pulse-update", (ev) => {
    if (ev?.payload) render(ev.payload);
  });

  // 每 30 秒更新一次相对时间文案（如“刚刚” -> “1分钟前”）
  setInterval(() => {
    if (state.payload && !document.hidden) render(state.payload);
  }, 30000);
}

async function init() {
  if (window.lucide) {
    window.lucide.createIcons();
  }
  applyTheme(state.theme);
  bindEvents();
  const payload = await invoke("get_state").catch(() => null);
  if (payload) render(payload);
}

init();
