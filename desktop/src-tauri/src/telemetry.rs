use crate::codex::{
    load_codex_recent_rollout_paths, load_codex_state_threads, read_codex_quota, CodexQuotaStatus,
    CodexStateThread,
};
use crate::dsh::{
    detect_dsh_home, parse_dsh_projcache, read_workbuddy_quota, WorkBuddyCliOverlay,
    WorkBuddyQuotaStatus,
};
use crate::grok::{resolve_grok_home, GrokScanner};
use crate::pricing::{normalize_model_id, PricingEngine};
use chrono::{DateTime, Local, TimeZone, Timelike};
use regex::Regex;
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub struct DataPaths {
    pub tarobird_db: PathBuf,
    pub tarobird_bots_dir: PathBuf,
    pub opencode_db: PathBuf,
    pub codex_sessions_dir: PathBuf,
    pub codex_archived_dir: PathBuf,
    pub codex_state_db: PathBuf,
    pub antigravity_brain_dirs: Vec<PathBuf>,
    pub antigravity_summaries_dbs: Vec<PathBuf>,
    pub gravitybox_dir: PathBuf,
    pub gravitybox_db: PathBuf,
    pub dsh_home: PathBuf,
    pub dsh_projcache_dir: PathBuf,
    pub grok_home: PathBuf,
    pub island_bridge_file: PathBuf,
}

impl DataPaths {
    pub fn detect() -> Self {
        let home = std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("."));
        let appdata = std::env::var("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|_| home.join("AppData").join("Roaming"));

        let tarobird_host = appdata.join("com.tarobot.client").join("host");
        let gemini_root = home.join(".gemini");
        let antigravity_brain_dirs = vec![
            gemini_root.join("antigravity").join("brain"),
            gemini_root.join("antigravity-cli").join("brain"),
            gemini_root.join("antigravity-ide").join("brain"),
        ];
        let antigravity_summaries_dbs = vec![
            gemini_root.join("antigravity").join("conversation_summaries.db"),
            gemini_root.join("antigravity-cli").join("conversation_summaries.db"),
            gemini_root.join("antigravity-ide").join("conversation_summaries.db"),
        ];
        let gb_dir = appdata.join("GravityBox");
        let dsh_home = detect_dsh_home();
        let dsh_projcache_dir = dsh_home
            .join("storages")
            .join("session_projcache")
            .join("sessions");
        Self {
            tarobird_db: tarobird_host.join("hub.sqlite"),
            tarobird_bots_dir: tarobird_host.join("bots"),
            opencode_db: home.join(".local").join("share").join("opencode").join("opencode.db"),
            codex_sessions_dir: home.join(".codex").join("sessions"),
            codex_archived_dir: home.join(".codex").join("archived_sessions"),
            codex_state_db: home.join(".codex").join("state_5.sqlite"),
            antigravity_brain_dirs,
            antigravity_summaries_dbs,
            gravitybox_db: gb_dir.join("usage-ledger-v2.sqlite"),
            gravitybox_dir: gb_dir,
            dsh_home,
            dsh_projcache_dir,
            grok_home: resolve_grok_home(&home),
            island_bridge_file: appdata.join("Yuke").join("agent-pulse-live.json"),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct BotInfo {
    pub id: String,
    pub name: String,
    pub engine: String,
    pub model: String,
    pub normalized_model: String,
    pub online: bool,
}

#[derive(Debug, Clone)]
struct RawRecord {
    id: String,
    ts_ms: i64,
    date_key: String,
    engine: String,
    session_id: String,
    model: String,
    input_tokens: u64,
    output_tokens: u64,
    cached_tokens: u64,
    cache_write_tokens: u64,
    total_tokens: u64,
    ttft_ms: Option<u64>,
    tps: Option<f64>,
    recorded_cost_usd: f64,
    title: String,
    request_count: u64,
    // 若来自 TaroBird usage.json 兜底，已预先归属
    fixed_bot_id: Option<String>,
    fixed_bot_name: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RequestItem {
    pub id: String,
    pub ts_ms: i64,
    pub date_key: String,
    pub scope: String, // "tarobird" | "external"
    pub bot_id: String,
    pub bot_name: String,
    pub engine: String,
    pub model: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub total_tokens: u64,
    pub ttft_ms: Option<u64>,
    pub tps: Option<f64>,
    pub cost_usd: f64,
    pub unpriced: bool,
    pub title: String,
    pub request_count: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct UsageTotals {
    pub total_tokens: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub total_cost_usd: f64,
    pub request_count: u64,
    pub avg_tokens_per_request: u64,
    pub cache_hit_rate: f64,
    pub avg_tps: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SeriesPoint {
    pub key: String,
    pub label: String,
    pub total_tokens: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub requests: u64,
    pub cost_usd: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelSlice {
    pub model: String,
    pub cost_usd: f64,
    pub total_tokens: u64,
    pub requests: u64,
    pub share: f64,
    pub unpriced: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct BotBreakdown {
    pub bot_id: String,
    pub bot_name: String,
    pub engine: String,
    pub scope: String,
    pub cost_usd: f64,
    pub total_tokens: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub requests: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct QuotaWindowItem {
    pub id: String,
    pub label: String,
    pub remaining_pct: f64,
    pub reset_time: String,
    pub reset_label: String,
    pub stale: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct QuotaGroupItem {
    pub key: String,
    pub display_name: String,
    pub windows: Vec<QuotaWindowItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AntigravityQuotaStatus {
    pub available: bool,
    pub gravitybox_running: bool,
    pub tier: String,
    pub app_version: String,
    pub observed_at_ms: i64,
    pub source_note: String,
    pub groups: Vec<QuotaGroupItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UsageSummary {
    pub generated_at: String,
    pub totals: UsageTotals,
    pub series: Vec<SeriesPoint>,
    pub models: Vec<ModelSlice>,
    pub bot_breakdown: Vec<BotBreakdown>,
    pub unpriced_models: Vec<String>,
    pub observed_models: Vec<String>,
    pub bots: Vec<BotInfo>,
    pub antigravity_quota: AntigravityQuotaStatus,
    pub codex_quota: CodexQuotaStatus,
    pub workbuddy_quota: WorkBuddyQuotaStatus,
}

#[derive(Debug, Clone, Serialize)]
pub struct RequestLedgerPage {
    pub total: usize,
    pub limit: usize,
    pub offset: usize,
    pub items: Vec<RequestItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LiveToday {
    pub total_tokens: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub cost_input: f64,
    pub cost_output: f64,
    pub cost_cache: f64,
    pub total_cost_usd: f64,
    pub request_count: u64,
    pub cache_hit_rate: f64,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct TrendPoint {
    pub ts: i64,
    pub tps: f64,
    pub cache_k: f64,
    pub input_k: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct LiveBotCard {
    pub id: String,
    pub name: String,
    pub engine: String,
    pub model: String,
    pub normalized_model: String,
    pub online: bool,
    pub is_running: bool,
    pub state: String,
    pub state_label: String,
    pub stalled: bool,
    pub silence_sec: u64,
    pub current_tps: f64,
    pub last_step_tps: Option<f64>,
    pub last_ttft_ms: Option<u64>,
    pub sparkline: Vec<f64>,
    pub elapsed_sec: u64,
    pub action_count: u64,
    pub snippet: String,
    pub turn_tokens: u64,
    pub today_tokens: u64,
    pub today_cost_usd: f64,
    pub today_requests: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct LiveSnapshot {
    pub ts: i64,
    pub active_count: usize,
    pub stalled_count: usize,
    pub total_bots: usize,
    pub online_bots: usize,
    pub aggregate_tps: f64,
    pub top_active_name: String,
    pub top_active_model: String,
    pub today_all: LiveToday,
    pub today_tarobird: LiveToday,
    pub trend: Vec<TrendPoint>,
    pub bots: Vec<LiveBotCard>,
}

#[derive(Debug, Clone, Serialize)]
struct IslandBridgePayload {
    ts: i64,
    active_count: usize,
    stalled: bool,
    aggregate_tps: f64,
    output_tps: f64,
    input_tps: f64,
    top_bot_name: String,
    top_bot_tps: f64,
    today_tokens: u64,
    today_cost_usd: f64,
}

#[derive(Default, Clone, Copy)]
struct TodayAggTotals {
    total_tokens: u64,
    input_tokens: u64,
    output_tokens: u64,
    cached_tokens: u64,
    cost_input: f64,
    cost_output: f64,
    cost_cache: f64,
    total_cost_usd: f64,
    request_count: u64,
}

impl TodayAggTotals {
    fn add_assign(&mut self, other: &TodayAggTotals) {
        self.total_tokens += other.total_tokens;
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cached_tokens += other.cached_tokens;
        self.cost_input += other.cost_input;
        self.cost_output += other.cost_output;
        self.cost_cache += other.cost_cache;
        self.total_cost_usd += other.total_cost_usd;
        self.request_count += other.request_count;
    }

    fn add_to_live(&self, dst: &mut LiveToday) {
        dst.total_tokens += self.total_tokens;
        dst.input_tokens += self.input_tokens;
        dst.output_tokens += self.output_tokens;
        dst.cached_tokens += self.cached_tokens;
        dst.cost_input += self.cost_input;
        dst.cost_output += self.cost_output;
        dst.cost_cache += self.cost_cache;
        dst.total_cost_usd += self.total_cost_usd;
        dst.request_count += self.request_count;
    }
}

#[derive(Default, Clone)]
struct TodayFileAgg {
    stamp: String,
    session_id: String,
    offset: u64,
    totals: TodayAggTotals,
    // Codex 增量续读状态（Antigravity 忽略这些字段）
    current_model: String,
    prev_in: u64,
    prev_cached: u64,
    prev_cw: u64,
    prev_out: u64,
    prev_reason: u64,
    prev_total: u64,
}

#[derive(Default, Clone)]
struct LiveFileCursor {
    offset: u64,
    full_offset: u64,
    last_mtime_ms: i64,
    session_id: String,
    prev_out: u64,
    prev_in: u64,
    prev_cached: u64,
    latest_total: u64,
    latest_output: u64,
    last_step_tps: Option<f64>,
    last_step_ts: i64,
    last_turn_start: i64,
    prev_step_ts: i64,
}

#[derive(Default)]
struct SlidingEngineRate {
    events: VecDeque<(i64, u64, u64)>, // (ts_ms, out_tokens, in_tokens)
    ema_out_tps: f64,
    ema_in_tps: f64,
    last_active_ms: i64,
    active_sessions: usize,
    top_model: String,
}

impl SlidingEngineRate {
    fn push(&mut self, ts_ms: i64, out_tok: u64, in_tok: u64) {
        if out_tok == 0 && in_tok == 0 {
            return;
        }
        self.events.push_back((ts_ms, out_tok, in_tok));
        if ts_ms > self.last_active_ms {
            self.last_active_ms = ts_ms;
        }
    }

    fn compute(&mut self, now: i64) -> (f64, f64) {
        let cutoff = now - 12_000;
        while let Some(&(ts, _, _)) = self.events.front() {
            if ts < cutoff {
                self.events.pop_front();
            } else {
                break;
            }
        }
        let mut sum_out = 0u64;
        let mut sum_in = 0u64;
        for &(_, o, i) in &self.events {
            sum_out = sum_out.saturating_add(o);
            sum_in = sum_in.saturating_add(i);
        }
        // 10 秒平滑窗口，消除按轮次落盘带来的忽零忽跳
        let raw_out_tps = sum_out as f64 / 10.0;
        let raw_in_tps = sum_in as f64 / 10.0;

        // 长上下文预填充阶段（output < 0.1 且 input > 0）折算温和活跃速率，保证码表鲜活跳动
        let effective_out = if raw_out_tps >= 0.1 {
            raw_out_tps
        } else if raw_in_tps > 0.0 {
            (raw_in_tps * 0.015).clamp(1.2, 48.0)
        } else {
            0.0
        };

        if effective_out > 0.0 {
            self.ema_out_tps = if self.ema_out_tps > 0.0 {
                (self.ema_out_tps * 0.45 + effective_out * 0.55).clamp(0.0, 4500.0)
            } else {
                effective_out.clamp(0.0, 4500.0)
            };
        } else if self.ema_out_tps > 0.25 {
            self.ema_out_tps *= 0.65;
        } else {
            self.ema_out_tps = 0.0;
        }

        if raw_in_tps > 0.0 {
            self.ema_in_tps = if self.ema_in_tps > 0.0 {
                self.ema_in_tps * 0.45 + raw_in_tps * 0.55
            } else {
                raw_in_tps
            };
        } else if self.ema_in_tps > 1.0 {
            self.ema_in_tps *= 0.65;
        } else {
            self.ema_in_tps = 0.0;
        }

        (
            (self.ema_out_tps * 10.0).round() / 10.0,
            (self.ema_in_tps * 10.0).round() / 10.0,
        )
    }
}

#[derive(Default)]
struct BotTracker {
    prev_ts: i64,
    prev_stream_tok: u64,
    prev_exact_out: u64,
    ema_tps: f64,
    history: VecDeque<f64>,
    last_delta_ts: i64,
    last_step_tps: Option<f64>,
    last_ttft_ms: Option<u64>,
}

struct CodexFileEntry {
    stamp: String,
    session_id: String,
    latest_total: u64,
    latest_output: u64,
    latest_cached: u64,
    records: Vec<RawRecord>,
}

#[derive(Clone, Default)]
struct RunJournalCache {
    last_seq: i64,
    updated_at: i64,
    est_tok: u64,
    current_tool: String,
    snippet: String,
}

struct AgTranscriptEntry {
    stamp: String,
    conv_id: String,
    records: Vec<RawRecord>,
}

pub struct TelemetryEngine {
    paths: DataPaths,
    codex_cache: HashMap<PathBuf, CodexFileEntry>,
    codex_full_scan_done: bool,
    codex_state_stamp: String,
    codex_state_threads: Vec<CodexStateThread>,
    dsh_cache: HashMap<PathBuf, (String, Option<RawRecord>)>,
    grok_scanner: GrokScanner,
    grok_records: Vec<RawRecord>,
    grok_scan_stamp: String,
    ag_transcript_cache: HashMap<PathBuf, AgTranscriptEntry>,
    ag_summaries_stamp: String,
    ag_titles: HashMap<String, String>,
    opencode_stamp: String,
    opencode_records: Vec<RawRecord>,
    gb_stamp: String,
    gb_records: Vec<RawRecord>,
    bots_stamp: String,
    session_file_stamps: HashMap<PathBuf, (String, Vec<String>)>,
    session_map_ts: i64,
    session_to_bot: HashMap<String, String>,
    analytics_ts: i64,
    analytics_sig: String,
    cached_bots: Vec<BotInfo>,
    cached_records: Vec<RequestItem>,
    // 实时轮询增量缓存（文件未变化时零 SQLite 扫描）
    hub_live_stamp: String,
    cached_active_runs: HashMap<String, ActiveRunSample>,
    run_journal_cache: HashMap<(String, String), RunJournalCache>,
    opencode_live_stamp: String,
    cached_opencode_live: HashMap<String, NativeLiveSample>,
    // 无头轻路径今日缓存（仅维护今日活跃文件标量汇总，避免常驻加载 4 万条历史明细）
    today_light_ts: i64,
    today_light_day: String,
    today_ag_cache: HashMap<PathBuf, TodayFileAgg>,
    today_codex_cache: HashMap<PathBuf, TodayFileAgg>,
    today_dsh_cache: HashMap<PathBuf, (String, String, TodayAggTotals)>,
    today_oc_stamp: String,
    today_oc_by_sid: HashMap<String, TodayAggTotals>,
    usage_json_cache: HashMap<PathBuf, (String, TodayAggTotals)>,
    // Antigravity 目录扫描节流缓存（避免每 2s 全量 stat 380+ 目录）
    ag_dir_scan_ts: i64,
    ag_brain_dir_stamps: HashMap<PathBuf, i64>,
    ag_known_recent_dirs: Vec<(String, PathBuf)>,
    // 全引擎实时增量游标与滑动速率窗口（Antigravity + 独立 Codex + 独立 OpenCode + 独立 DeepSeek Harness）
    ag_live_cursors: HashMap<PathBuf, LiveFileCursor>,
    codex_live_cursors: HashMap<PathBuf, LiveFileCursor>,
    dsh_live_cursors: HashMap<PathBuf, (String, u64, u64, i64, String, Option<f64>)>,
    oc_ext_cursors: HashMap<String, (u64, u64)>,
    ag_live_rate: SlidingEngineRate,
    codex_ext_rate: SlidingEngineRate,
    opencode_ext_rate: SlidingEngineRate,
    dsh_ext_rate: SlidingEngineRate,
    // 今日统计缓存
    today_cache_key: (i64, String),
    cached_today_all: LiveToday,
    cached_today_tb: LiveToday,
    cached_today_by_bot: HashMap<String, (u64, f64, u64)>,
    // 灵动岛桥接文件去重节流
    last_bridge_sig: String,
    last_bridge_write_ms: i64,
    live_trackers: HashMap<String, BotTracker>,
    global_trend: VecDeque<TrendPoint>,
    prev_today_cache: u64,
    prev_today_input: u64,
}

impl TelemetryEngine {
    pub fn new() -> Self {
        let mut trend = VecDeque::with_capacity(24);
        let now = now_ms();
        for i in (0..20).rev() {
            trend.push_back(TrendPoint {
                ts: now - i * 1000,
                tps: 0.0,
                cache_k: 0.0,
                input_k: 0.0,
            });
        }
        let empty_today = LiveToday {
            total_tokens: 0,
            input_tokens: 0,
            output_tokens: 0,
            cached_tokens: 0,
            cost_input: 0.0,
            cost_output: 0.0,
            cost_cache: 0.0,
            total_cost_usd: 0.0,
            request_count: 0,
            cache_hit_rate: 0.0,
        };
        Self {
            paths: DataPaths::detect(),
            codex_cache: HashMap::new(),
            codex_full_scan_done: false,
            codex_state_stamp: String::new(),
            codex_state_threads: Vec::new(),
            dsh_cache: HashMap::new(),
            grok_scanner: GrokScanner::new(),
            grok_records: Vec::new(),
            grok_scan_stamp: String::new(),
            ag_transcript_cache: HashMap::new(),
            ag_summaries_stamp: String::new(),
            ag_titles: HashMap::new(),
            opencode_stamp: String::new(),
            opencode_records: Vec::new(),
            gb_stamp: String::new(),
            gb_records: Vec::new(),
            bots_stamp: String::new(),
            session_file_stamps: HashMap::new(),
            session_map_ts: 0,
            session_to_bot: HashMap::new(),
            analytics_ts: 0,
            analytics_sig: String::new(),
            cached_bots: Vec::new(),
            cached_records: Vec::new(),
            hub_live_stamp: String::new(),
            cached_active_runs: HashMap::new(),
            run_journal_cache: HashMap::new(),
            opencode_live_stamp: String::new(),
            cached_opencode_live: HashMap::new(),
            today_light_ts: 0,
            today_light_day: String::new(),
            today_ag_cache: HashMap::new(),
            today_codex_cache: HashMap::new(),
            today_dsh_cache: HashMap::new(),
            today_oc_stamp: String::new(),
            today_oc_by_sid: HashMap::new(),
            usage_json_cache: HashMap::new(),
            ag_dir_scan_ts: 0,
            ag_brain_dir_stamps: HashMap::new(),
            ag_known_recent_dirs: Vec::new(),
            ag_live_cursors: HashMap::new(),
            codex_live_cursors: HashMap::new(),
            dsh_live_cursors: HashMap::new(),
            oc_ext_cursors: HashMap::new(),
            ag_live_rate: SlidingEngineRate::default(),
            codex_ext_rate: SlidingEngineRate::default(),
            opencode_ext_rate: SlidingEngineRate::default(),
            dsh_ext_rate: SlidingEngineRate::default(),
            today_cache_key: (0, String::new()),
            cached_today_all: empty_today.clone(),
            cached_today_tb: empty_today,
            cached_today_by_bot: HashMap::new(),
            last_bridge_sig: String::new(),
            last_bridge_write_ms: 0,
            live_trackers: HashMap::new(),
            global_trend: trend,
            prev_today_cache: 0,
            prev_today_input: 0,
        }
    }

    pub fn invalidate(&mut self) {
        self.analytics_ts = 0;
        self.analytics_sig.clear();
        self.session_map_ts = 0;
        self.session_file_stamps.clear();
        self.bots_stamp.clear();
        self.opencode_stamp.clear();
        self.ag_summaries_stamp.clear();
        self.gb_stamp.clear();
        self.codex_full_scan_done = false;
        self.codex_state_stamp.clear();
        self.dsh_cache.clear();
        self.grok_records.clear();
        self.grok_scan_stamp.clear();
        self.hub_live_stamp.clear();
        self.opencode_live_stamp.clear();
        self.run_journal_cache.clear();
        self.today_light_ts = 0;
        self.today_light_day.clear();
        self.today_ag_cache.clear();
        self.today_codex_cache.clear();
        self.today_dsh_cache.clear();
        self.today_oc_stamp.clear();
        self.today_oc_by_sid.clear();
        self.usage_json_cache.clear();
        self.ag_dir_scan_ts = 0;
        self.ag_brain_dir_stamps.clear();
        self.ag_known_recent_dirs.clear();
        self.today_cache_key = (0, String::new());
    }

    /// 0 窗口无头模式释放重型历史明细缓存（保留轻量今日汇总与实时游标），将常驻内存压至最低
    pub fn evict_heavy_caches(&mut self) {
        self.cached_records.clear();
        self.cached_records.shrink_to_fit();
        self.gb_records.clear();
        self.gb_records.shrink_to_fit();
        self.gb_stamp.clear();
        self.opencode_records.clear();
        self.opencode_records.shrink_to_fit();
        self.opencode_stamp.clear();
        self.codex_cache.clear();
        self.codex_cache.shrink_to_fit();
        self.codex_full_scan_done = false;
        self.codex_state_threads.clear();
        self.codex_state_threads.shrink_to_fit();
        self.codex_state_stamp.clear();
        self.dsh_cache.clear();
        self.dsh_cache.shrink_to_fit();
        self.ag_transcript_cache.clear();
        self.ag_transcript_cache.shrink_to_fit();
        self.ag_titles.clear();
        self.ag_titles.shrink_to_fit();
        self.ag_summaries_stamp.clear();
        self.analytics_ts = 0;
        self.analytics_sig.clear();
    }

    fn open_ro(path: &Path) -> Option<Connection> {
        if !path.exists() {
            return None;
        }
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .ok()?;
        let _ = conn.busy_timeout(Duration::from_millis(1200));
        Some(conn)
    }

    fn load_bots(&mut self, force: bool) -> Vec<BotInfo> {
        let stamp = file_stamp(&self.paths.tarobird_db);
        if !force && !stamp.is_empty() && stamp == self.bots_stamp && !self.cached_bots.is_empty() {
            return self.cached_bots.clone();
        }
        let mut out = Vec::new();
        let Some(conn) = Self::open_ro(&self.paths.tarobird_db) else {
            return out;
        };
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, name, engine, model, online, deleted_at FROM bots",
        ) else {
            return out;
        };
        if let Ok(rows) = stmt.query_map([], |row| {
            let deleted: Option<i64> = row.get(5).ok();
            let id: String = row.get(0)?;
            let name: Option<String> = row.get(1).ok();
            let engine: Option<String> = row.get(2).ok();
            let model: Option<String> = row.get(3).ok();
            let online: i64 = row.get(4).unwrap_or(0);
            Ok((deleted, id, name, engine, model, online))
        }) {
            for r in rows.flatten() {
                if r.0.is_some() {
                    continue;
                }
                let model = r.4.unwrap_or_default();
                let engine = r.3.unwrap_or_else(|| "unknown".to_string()).to_lowercase();
                out.push(BotInfo {
                    name: r.2.unwrap_or_else(|| r.1.clone()),
                    id: r.1,
                    engine,
                    normalized_model: normalize_model_id(&model),
                    model,
                    online: r.5 != 0,
                });
            }
        }
        self.bots_stamp = stamp;
        out
    }

    fn load_session_map(&mut self, force: bool) -> bool {
        let now = now_ms();
        if !force && now - self.session_map_ts < 30_000 && !self.session_to_bot.is_empty() {
            return false;
        }
        let Ok(entries) = fs::read_dir(&self.paths.tarobird_bots_dir) else {
            return false;
        };
        static RE_SID: OnceLock<Regex> = OnceLock::new();
        let re = RE_SID.get_or_init(|| Regex::new(r#""sessionId"\s*:\s*"([^"]+)""#).unwrap());

        let mut any_changed = force || self.session_to_bot.is_empty();
        let mut seen_files: HashSet<PathBuf> = HashSet::new();
        let mut next_map: HashMap<String, String> = HashMap::new();

        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(bot_id) = entry.file_name().to_str().map(|s| s.to_string()) else {
                continue;
            };

            let sess_file = path.join("session.json");
            let s_stamp = file_stamp(&sess_file);
            if !s_stamp.is_empty() {
                seen_files.insert(sess_file.clone());
                let cached_ok = !force
                    && self
                        .session_file_stamps
                        .get(&sess_file)
                        .map(|(st, _)| st == &s_stamp)
                        .unwrap_or(false);
                if !cached_ok {
                    any_changed = true;
                    let mut ids = Vec::new();
                    if let Ok(text) = fs::read_to_string(&sess_file) {
                        if let Ok(val) = serde_json::from_str::<Value>(&text) {
                            if let Some(chats) = val.get("chats").and_then(Value::as_array) {
                                for ch in chats {
                                    for field in ["codexSessionId", "sessionId"] {
                                        if let Some(sid) = ch.get(field).and_then(Value::as_str) {
                                            if !sid.is_empty() {
                                                ids.push(sid.to_string());
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    self.session_file_stamps.insert(sess_file.clone(), (s_stamp, ids));
                }
                if let Some((_, ids)) = self.session_file_stamps.get(&sess_file) {
                    for sid in ids {
                        next_map.insert(sid.clone(), bot_id.clone());
                    }
                }
            }

            let tl_file = path.join("timeline.log.jsonl");
            let t_stamp = file_stamp(&tl_file);
            if !t_stamp.is_empty() {
                seen_files.insert(tl_file.clone());
                let cached_ok = !force
                    && self
                        .session_file_stamps
                        .get(&tl_file)
                        .map(|(st, _)| st == &t_stamp)
                        .unwrap_or(false);
                if !cached_ok {
                    any_changed = true;
                    let mut ids = Vec::new();
                    if let Ok(text) = fs::read_to_string(&tl_file) {
                        for cap in re.captures_iter(&text) {
                            if let Some(m) = cap.get(1) {
                                ids.push(m.as_str().to_string());
                            }
                        }
                    }
                    self.session_file_stamps.insert(tl_file.clone(), (t_stamp, ids));
                }
                if let Some((_, ids)) = self.session_file_stamps.get(&tl_file) {
                    for sid in ids {
                        next_map.insert(sid.clone(), bot_id.clone());
                    }
                }
            }
        }
        self.session_file_stamps.retain(|k, _| seen_files.contains(k));
        if any_changed {
            self.session_to_bot = next_map;
        }
        self.session_map_ts = now;
        any_changed
    }

    fn load_opencode(&mut self) {
        let stamp = file_stamp(&self.paths.opencode_db);
        if stamp.is_empty() {
            self.opencode_records.clear();
            return;
        }
        if stamp == self.opencode_stamp {
            return;
        }
        let Some(conn) = Self::open_ro(&self.paths.opencode_db) else {
            return;
        };

        let mut titles: HashMap<String, String> = HashMap::new();
        if let Ok(mut st) = conn.prepare("SELECT id, title FROM session_v2") {
            if let Ok(rows) = st.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
            }) {
                for (id, t) in rows.flatten() {
                    titles.insert(id, t.unwrap_or_default());
                }
            }
        }

        let mut records = Vec::new();
        if let Ok(mut st) = conn.prepare(
            "SELECT id, session_id, time_created, time_updated, data FROM session_message WHERE type='assistant'",
        ) {
            if let Ok(rows) = st.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2).unwrap_or(0),
                    row.get::<_, i64>(3).unwrap_or(0),
                    row.get::<_, String>(4)?,
                ))
            }) {
                for (id, sid, t_created, t_updated, data_str) in rows.flatten() {
                    let Ok(d) = serde_json::from_str::<Value>(&data_str) else {
                        continue;
                    };
                    let Some(tok) = d.get("tokens") else {
                        continue;
                    };
                    let input = val_u64(tok.get("input"));
                    let output = val_u64(tok.get("output"));
                    let reasoning = val_u64(tok.get("reasoning"));
                    let cache_read = val_u64(tok.get("cache").and_then(|c| c.get("read")));
                    let cache_write = val_u64(tok.get("cache").and_then(|c| c.get("write")));
                    let billable_out = output + reasoning;
                    let total = input + cache_read + cache_write + billable_out;
                    if total == 0 {
                        continue;
                    }

                    let time_obj = d.get("time");
                    let created = time_obj.and_then(|t| t.get("created")).and_then(Value::as_i64).unwrap_or(t_created);
                    let first = time_obj.and_then(|t| t.get("firstToken")).and_then(Value::as_i64).unwrap_or(0);
                    let streamed = time_obj.and_then(|t| t.get("streamed")).and_then(Value::as_i64).unwrap_or(0);
                    let completed = time_obj.and_then(|t| t.get("completed")).and_then(Value::as_i64).unwrap_or(if streamed > 0 { streamed } else { t_updated });

                    let ttft_ms = if first > created && first - created < 600_000 {
                        Some((first - created) as u64)
                    } else {
                        None
                    };
                    let gen_ms = if first > 0 && streamed > first {
                        Some(streamed - first)
                    } else if completed > created {
                        Some(completed - created)
                    } else {
                        None
                    };
                    let tps = gen_ms
                        .filter(|&ms| ms >= 80 && billable_out > 0)
                        .map(|ms| (billable_out as f64 / (ms as f64 / 1000.0) * 10.0).round() / 10.0)
                        .filter(|&v| v <= 2000.0);

                    let prov = d.get("model").and_then(|m| m.get("providerID")).and_then(Value::as_str).unwrap_or("");
                    let mid = d.get("model").and_then(|m| m.get("id")).and_then(Value::as_str).unwrap_or("unknown");
                    let raw_model = if !prov.is_empty() {
                        format!("{prov}/{mid}")
                    } else {
                        mid.to_string()
                    };
                    let ts_ms = if completed > 0 { completed } else { created };

                    records.push(RawRecord {
                        id: format!("oc:{id}"),
                        ts_ms,
                        date_key: local_date_key(ts_ms),
                        engine: "opencode".to_string(),
                        session_id: sid.clone(),
                        model: normalize_model_id(&raw_model),
                        input_tokens: input,
                        output_tokens: billable_out,
                        cached_tokens: cache_read,
                        cache_write_tokens: cache_write,
                        total_tokens: total,
                        ttft_ms,
                        tps,
                        recorded_cost_usd: d.get("cost").and_then(Value::as_f64).unwrap_or(0.0).max(0.0),
                        title: titles.get(&sid).cloned().unwrap_or_default(),
                        request_count: 1,
                        fixed_bot_id: None,
                        fixed_bot_name: None,
                    });
                }
            }
        }
        self.opencode_stamp = stamp;
        self.opencode_records = records;
    }

    fn load_codex(&mut self, force: bool) -> (Vec<RawRecord>, bool) {
        let mut changed = false;
        if force || !self.codex_full_scan_done {
            let mut files = Vec::new();
            collect_jsonl_files(&self.paths.codex_sessions_dir, &mut files);
            collect_jsonl_files(&self.paths.codex_archived_dir, &mut files);
            let active_set: HashSet<PathBuf> = files.iter().cloned().collect();
            self.codex_cache.retain(|k, _| active_set.contains(k));
            for fp in files {
                let stamp = file_stamp(&fp);
                if stamp.is_empty() {
                    continue;
                }
                let needs_parse = self
                    .codex_cache
                    .get(&fp)
                    .map(|e| e.stamp != stamp)
                    .unwrap_or(true);
                if needs_parse {
                    changed = true;
                    let parsed = parse_codex_jsonl(&fp, stamp);
                    self.codex_cache.insert(fp, parsed);
                }
            }
            self.codex_full_scan_done = true;
        } else {
            // 增量扫描：今天/昨天日期目录 + state_5.sqlite 近 2 天活跃路径（防跨日老会话漏扫）
            let now = Local::now();
            let mut inc_paths: HashSet<PathBuf> = HashSet::new();
            for offset_days in [0i64, 1i64] {
                let dt = now - chrono::Duration::days(offset_days);
                let day_dir = self
                    .paths
                    .codex_sessions_dir
                    .join(format!("{:04}", dt.format("%Y")))
                    .join(format!("{:02}", dt.format("%m")))
                    .join(format!("{:02}", dt.format("%d")));
                if let Ok(entries) = fs::read_dir(&day_dir) {
                    for e in entries.flatten() {
                        let fp = e.path();
                        if fp.extension().and_then(|s| s.to_str()) == Some("jsonl") {
                            inc_paths.insert(fp);
                        }
                    }
                }
            }
            let min_sec = (now_ms() / 1000).saturating_sub(2 * 86_400);
            for fp in load_codex_recent_rollout_paths(&self.paths.codex_state_db, min_sec, 40) {
                inc_paths.insert(fp);
            }
            for fp in inc_paths {
                let stamp = file_stamp(&fp);
                if stamp.is_empty() {
                    continue;
                }
                let needs_parse = self
                    .codex_cache
                    .get(&fp)
                    .map(|c| c.stamp != stamp)
                    .unwrap_or(true);
                if needs_parse {
                    changed = true;
                    let parsed = parse_codex_jsonl(&fp, stamp);
                    self.codex_cache.insert(fp, parsed);
                }
            }
        }

        // 同步读取 state_5.sqlite，用于补齐已被 Codex 自动滚动清理（>7天）的历史线程总账
        let st_stamp = file_stamp(&self.paths.codex_state_db);
        if st_stamp.is_empty() {
            if !self.codex_state_threads.is_empty() {
                self.codex_state_threads.clear();
                self.codex_state_stamp.clear();
                changed = true;
            }
        } else if force || st_stamp != self.codex_state_stamp {
            self.codex_state_threads = load_codex_state_threads(&self.paths.codex_state_db);
            self.codex_state_stamp = st_stamp;
            changed = true;
        }

        let mut all = Vec::new();
        let mut covered_tids: HashSet<String> = HashSet::new();
        // 统计现存 JSONL 中各模型的真实 (uncached_in, cached, output) 构成，用于精准拆分历史归档总 Token
        let mut ratios_by_model: HashMap<String, (u64, u64, u64)> = HashMap::new();
        let mut ratio_global: (u64, u64, u64) = (0, 0, 0);

        for entry in self.codex_cache.values() {
            if !entry.session_id.is_empty() {
                covered_tids.insert(entry.session_id.clone());
            }
            for rec in &entry.records {
                let e = ratios_by_model.entry(rec.model.clone()).or_insert((0, 0, 0));
                e.0 = e.0.saturating_add(rec.input_tokens);
                e.1 = e.1.saturating_add(rec.cached_tokens);
                e.2 = e.2.saturating_add(rec.output_tokens);
                ratio_global.0 = ratio_global.0.saturating_add(rec.input_tokens);
                ratio_global.1 = ratio_global.1.saturating_add(rec.cached_tokens);
                ratio_global.2 = ratio_global.2.saturating_add(rec.output_tokens);
            }
            all.extend(entry.records.iter().cloned());
        }

        for th in &self.codex_state_threads {
            if covered_tids.contains(&th.id) || th.tokens_used == 0 {
                continue;
            }
            let norm_model = normalize_model_id(&th.model);
            let (r_in, r_cac, r_out) = ratios_by_model
                .get(&norm_model)
                .copied()
                .filter(|&(i, c, o)| i + c + o >= 50_000)
                .or_else(|| {
                    if ratio_global.0 + ratio_global.1 + ratio_global.2 >= 50_000 {
                        Some(ratio_global)
                    } else {
                        None
                    }
                })
                .map(|(i, c, o)| {
                    let s = (i + c + o) as f64;
                    (i as f64 / s, c as f64 / s, o as f64 / s)
                })
                .unwrap_or((0.02, 0.975, 0.005));

            let tot = th.tokens_used;
            let est_out = ((tot as f64 * r_out).round() as u64).min(tot);
            let est_in = ((tot as f64 * r_in).round() as u64).min(tot.saturating_sub(est_out));
            let est_cac = tot.saturating_sub(est_out).saturating_sub(est_in);

            all.push(RawRecord {
                id: format!("cxdb:{}", th.id),
                ts_ms: th.ts_ms,
                date_key: local_date_key(th.ts_ms),
                engine: "codex".to_string(),
                session_id: th.id.clone(),
                model: norm_model,
                input_tokens: est_in,
                output_tokens: est_out,
                cached_tokens: est_cac,
                cache_write_tokens: 0,
                total_tokens: tot,
                ttft_ms: None,
                tps: None,
                recorded_cost_usd: 0.0,
                title: th.title.clone(),
                request_count: 1,
                fixed_bot_id: None,
                fixed_bot_name: None,
            });
        }
        (all, changed)
    }

    fn load_dsh(&mut self, force: bool) -> (Vec<RawRecord>, bool) {
        let mut changed = false;
        let Ok(entries) = fs::read_dir(&self.paths.dsh_projcache_dir) else {
            if !self.dsh_cache.is_empty() {
                self.dsh_cache.clear();
                changed = true;
            }
            return (Vec::new(), changed);
        };

        let mut active_set: HashSet<PathBuf> = HashSet::new();
        for e in entries.flatten() {
            let fp = e.path();
            if fp.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let Some(fname) = fp.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if fname.starts_with('.') {
                continue;
            }
            let Ok(meta) = fs::metadata(&fp) else {
                continue;
            };
            let mtime_ms = meta_mtime_ms(&meta);
            let stamp = format!("{}:{mtime_ms}", meta.len());
            active_set.insert(fp.clone());
            let needs_parse = force
                || self
                    .dsh_cache
                    .get(&fp)
                    .map(|(st, _)| st != &stamp)
                    .unwrap_or(true);
            if needs_parse {
                changed = true;
                let rec = parse_dsh_projcache(&fp, stamp.clone(), mtime_ms).map(|d| RawRecord {
                    id: format!("dsh:{}", d.session_id),
                    ts_ms: d.ts_ms,
                    date_key: local_date_key(d.ts_ms),
                    engine: "deepseek".to_string(),
                    session_id: d.session_id,
                    model: d.model,
                    input_tokens: d.input_tokens,
                    output_tokens: d.output_tokens,
                    cached_tokens: d.cached_tokens,
                    cache_write_tokens: d.cache_write_tokens,
                    total_tokens: d.total_tokens,
                    ttft_ms: d.ttft_ms,
                    tps: d.tps,
                    recorded_cost_usd: 0.0,
                    title: d.title,
                    request_count: d.steps,
                    fixed_bot_id: None,
                    fixed_bot_name: None,
                });
                self.dsh_cache.insert(fp, (stamp, rec));
            }
        }
        let prev_len = self.dsh_cache.len();
        self.dsh_cache.retain(|k, _| active_set.contains(k));
        if self.dsh_cache.len() != prev_len {
            changed = true;
        }

        let mut records = Vec::new();
        for (_, rec_opt) in self.dsh_cache.values() {
            if let Some(r) = rec_opt {
                records.push(r.clone());
            }
        }
        (records, changed)
    }

    fn load_grok(&mut self, force: bool) -> (Vec<RawRecord>, bool) {
        let (turns, _) = self.grok_scanner.scan(&self.paths.grok_home);
        let stamp = format!(
            "{}:{}",
            turns.len(),
            turns.iter().map(|t| t.ts_ms).max().unwrap_or(0)
        );
        let changed = force || stamp != self.grok_scan_stamp;
        if changed {
            self.grok_records = turns
                .into_iter()
                .map(|t| RawRecord {
                    id: format!("grok:{}:{}", t.session_id, t.turn_number),
                    ts_ms: t.ts_ms,
                    date_key: local_date_key(t.ts_ms),
                    engine: "grok".to_string(),
                    session_id: t.session_id,
                    model: t.model,
                    // 官方价目未单列缓存写入，计入输入后按输入价估算
                    input_tokens: t.input_tokens.saturating_add(t.cache_write_tokens),
                    output_tokens: t.output_tokens,
                    cached_tokens: t.cached_tokens,
                    cache_write_tokens: 0,
                    total_tokens: t.total_tokens,
                    ttft_ms: None,
                    tps: None,
                    recorded_cost_usd: t.recorded_cost_usd,
                    title: "Grok 会话".to_string(),
                    request_count: t.request_count.max(1),
                    fixed_bot_id: None,
                    fixed_bot_name: None,
                })
                .collect();
            self.grok_scan_stamp = stamp;
        }
        (self.grok_records.clone(), changed)
    }

    fn load_antigravity_titles(&mut self) -> bool {
        let stamp: String = self
            .paths
            .antigravity_summaries_dbs
            .iter()
            .map(|p| file_stamp(p))
            .collect::<Vec<_>>()
            .join("|");
        if stamp.chars().all(|c| c == '|') {
            if self.ag_titles.is_empty() {
                return false;
            }
            self.ag_titles.clear();
            self.ag_summaries_stamp.clear();
            return true;
        }
        if stamp == self.ag_summaries_stamp {
            return false;
        }
        let mut map = HashMap::new();
        for db_path in &self.paths.antigravity_summaries_dbs {
            let Some(conn) = Self::open_ro(db_path) else {
                continue;
            };
            if let Ok(mut st) = conn.prepare(
                "SELECT conversation_id, title FROM conversation_summaries WHERE title != ''",
            ) {
                if let Ok(rows) = st.query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                }) {
                    for (cid, title) in rows.flatten() {
                        let t = title.trim();
                        if !t.is_empty() {
                            map.entry(cid).or_insert_with(|| t.to_string());
                        }
                    }
                }
            };
        }
        self.ag_summaries_stamp = stamp;
        self.ag_titles = map;
        true
    }

    fn load_antigravity_transcripts(&mut self) -> (Vec<RawRecord>, HashSet<String>, bool) {
        let mut changed = false;
        let mut active_paths: HashSet<PathBuf> = HashSet::new();
        let mut ordered_paths: Vec<PathBuf> = Vec::new();

        for brain_dir in &self.paths.antigravity_brain_dirs {
            if let Ok(entries) = fs::read_dir(brain_dir) {
                for e in entries.flatten() {
                    let conv_dir = e.path();
                    if !conv_dir.is_dir() {
                        continue;
                    }
                    let Some(conv_id) = conv_dir.file_name().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    let fp = conv_dir
                        .join(".system_generated")
                        .join("logs")
                        .join("transcript.jsonl");
                    let stamp = simple_file_stamp(&fp);
                    if stamp.is_empty() {
                        continue;
                    }
                    if active_paths.insert(fp.clone()) {
                        ordered_paths.push(fp.clone());
                    }
                    let needs_parse = self
                        .ag_transcript_cache
                        .get(&fp)
                        .map(|c| c.stamp != stamp)
                        .unwrap_or(true);
                    if needs_parse {
                        changed = true;
                        let parsed = parse_antigravity_transcript(&fp, conv_id, stamp);
                        self.ag_transcript_cache.insert(fp, parsed);
                    }
                }
            }
        }

        let before_len = self.ag_transcript_cache.len();
        self.ag_transcript_cache.retain(|k, _| active_paths.contains(k));
        if self.ag_transcript_cache.len() != before_len {
            changed = true;
        }

        let mut all = Vec::new();
        let mut seen_ids: HashSet<String> = HashSet::new();
        let mut covered_cids: HashSet<String> = HashSet::new();
        for fp in &ordered_paths {
            let Some(entry) = self.ag_transcript_cache.get(fp) else {
                continue;
            };
            if entry.records.is_empty() {
                continue;
            }
            covered_cids.insert(entry.conv_id.clone());
            let title = self
                .ag_titles
                .get(&entry.conv_id)
                .cloned()
                .unwrap_or_else(|| "Antigravity 对话".to_string());
            for rec in &entry.records {
                if !seen_ids.insert(rec.id.clone()) {
                    continue;
                }
                let mut cloned = rec.clone();
                cloned.title = title.clone();
                all.push(cloned);
            }
        }
        (all, covered_cids, changed)
    }

    fn load_gravitybox(&mut self) {
        let stamp = file_stamp(&self.paths.gravitybox_db);
        if stamp.is_empty() {
            self.gb_records.clear();
            self.gb_stamp.clear();
            return;
        }
        if stamp == self.gb_stamp {
            return;
        }
        let Some(conn) = Self::open_ro(&self.paths.gravitybox_db) else {
            return;
        };
        let mut records = Vec::new();
        if let Ok(mut st) = conn.prepare(
            "SELECT event_key, timestamp, account_id, model, payload FROM events",
        ) {
            let map_row = |row: &rusqlite::Row<'_>| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1).unwrap_or(0),
                    row.get::<_, Option<String>>(2).ok().flatten().unwrap_or_default(),
                    row.get::<_, Option<String>>(3).ok().flatten().unwrap_or_default(),
                    row.get::<_, String>(4)?,
                ))
            };
            if let Ok(rows) = st.query_map([], map_row) {
                for (ek, ts_sec, acc, model_col, payload_str) in rows.flatten() {
                    let Ok(p) = serde_json::from_str::<Value>(&payload_str) else {
                        continue;
                    };
                    let input = val_u64(p.get("input_tokens"));
                    let output = val_u64(p.get("output_tokens"));
                    let cached = val_u64(p.get("cached_tokens"));
                    let cache_write = val_u64(p.get("cache_write_tokens"));
                    let total = input + output + cached + cache_write;
                    if total == 0 {
                        continue;
                    }
                    let ts_ms = if ts_sec > 0 {
                        ts_sec * 1000
                    } else {
                        val_u64(p.get("timestamp_seconds")) as i64 * 1000
                    };
                    let db_file = p.get("db_file").and_then(Value::as_str).unwrap_or("");
                    let sid = db_file
                        .strip_suffix(".db")
                        .or_else(|| db_file.strip_suffix(".pb"))
                        .unwrap_or(db_file)
                        .to_string();
                    let raw_model = if !model_col.is_empty() {
                        model_col
                    } else {
                        p.get("model")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown")
                            .to_string()
                    };
                    records.push(RawRecord {
                        id: format!("gb:{ek}"),
                        ts_ms,
                        date_key: local_date_key(ts_ms),
                        engine: "antigravity".to_string(),
                        session_id: sid,
                        model: normalize_model_id(&raw_model),
                        input_tokens: input,
                        output_tokens: output,
                        cached_tokens: cached,
                        cache_write_tokens: cache_write,
                        total_tokens: total,
                        ttft_ms: None,
                        tps: None,
                        recorded_cost_usd: 0.0,
                        title: if acc.is_empty() {
                            "Antigravity 历史归档".to_string()
                        } else {
                            format!("Antigravity ({acc})")
                        },
                        request_count: 1,
                        fixed_bot_id: None,
                        fixed_bot_name: None,
                    });
                }
            }
        }
        self.gb_stamp = stamp;
        self.gb_records = records;
    }

    fn load_tarobird_fallback(&self, bots: &[BotInfo], covered_bots: &HashSet<String>) -> Vec<RawRecord> {
        let mut records = Vec::new();
        for bot in bots {
            if covered_bots.contains(&bot.id) {
                continue;
            }
            let usage_path = self.paths.tarobird_bots_dir.join(&bot.id).join("usage.json");
            let Ok(text) = fs::read_to_string(&usage_path) else {
                continue;
            };
            let Ok(val) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            let Some(daily) = val.get("daily").and_then(Value::as_object) else {
                continue;
            };
            for (day_key, bucket) in daily {
                let input = val_u64(bucket.get("totalInputTokens"));
                let output = val_u64(bucket.get("totalOutputTokens"));
                let cached = val_u64(bucket.get("totalCachedTokens"));
                let reqs = val_u64(bucket.get("requestCount")).max(1);
                let total = input + output + cached;
                if total == 0 {
                    continue;
                }
                let ts_ms = bucket
                    .get("lastUpdatedAt")
                    .and_then(Value::as_str)
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .map(|dt| dt.timestamp_millis())
                    .unwrap_or_else(now_ms);
                records.push(RawRecord {
                    id: format!("tb:{}:{day_key}", bot.id),
                    ts_ms,
                    date_key: local_date_key(ts_ms),
                    engine: bot.engine.clone(),
                    session_id: String::new(),
                    model: normalize_model_id(&bot.model),
                    input_tokens: input,
                    output_tokens: output,
                    cached_tokens: cached,
                    cache_write_tokens: 0,
                    total_tokens: total,
                    ttft_ms: None,
                    tps: None,
                    recorded_cost_usd: bucket
                        .get("totalCostUsd")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0)
                        .max(0.0),
                    title: format!("{} · {day_key} 账本 ({reqs} 轮)", bot.name),
                    request_count: reqs,
                    fixed_bot_id: Some(bot.id.clone()),
                    fixed_bot_name: Some(bot.name.clone()),
                });
            }
        }
        records
    }

    pub fn ensure_analytics(&mut self, pricing: &mut PricingEngine, force: bool) {
        let now = now_ms();
        if !force && now - self.analytics_ts < 30_000 && !self.cached_records.is_empty() {
            return;
        }
        pricing.reload_gravitybox_if_needed();
        let prev_opencode_stamp = self.opencode_stamp.clone();
        let prev_gb_stamp = self.gb_stamp.clone();
        let prev_bots_stamp = self.bots_stamp.clone();

        let bots = self.load_bots(force);
        let sess_changed = self.load_session_map(force);
        self.load_opencode();
        let (codex, codex_changed) = self.load_codex(force);
        let (dsh_records, dsh_changed) = self.load_dsh(force);
        let (grok_records, grok_changed) = self.load_grok(force);
        let ag_titles_changed = self.load_antigravity_titles();
        let (ag_native, covered_ag_cids, ag_changed) = self.load_antigravity_transcripts();
        self.load_gravitybox();

        let sig = format!(
            "{}|{}|{}|{}|{}|{}|{}|{}",
            self.bots_stamp,
            self.opencode_stamp,
            self.gb_stamp,
            self.codex_cache.len(),
            self.codex_state_stamp,
            self.dsh_cache.len(),
            self.ag_transcript_cache.len(),
            covered_ag_cids.len()
        );
        let sources_changed = force
            || self.cached_records.is_empty()
            || sess_changed
            || codex_changed
            || dsh_changed
            || grok_changed
            || ag_changed
            || ag_titles_changed
            || sig != self.analytics_sig
            || self.opencode_stamp != prev_opencode_stamp
            || self.gb_stamp != prev_gb_stamp
            || self.bots_stamp != prev_bots_stamp;

        if !sources_changed {
            self.analytics_ts = now;
            return;
        }

        let bot_by_id: HashMap<String, BotInfo> =
            bots.iter().map(|b| (b.id.clone(), b.clone())).collect();

        let mut covered: HashSet<String> = HashSet::new();
        let mut combined: Vec<RequestItem> = Vec::with_capacity(
            self.opencode_records.len()
                + codex.len()
                + dsh_records.len()
                + grok_records.len()
                + ag_native.len()
                + self.gb_records.len()
                + 64,
        );

        // 按会话 ID（conv_id）精准去重合并：原生 transcript.jsonl 存在的会话直接走原生，已滚动清理的历史会话由 GravityBox 补齐
        for raw in self
            .opencode_records
            .iter()
            .chain(codex.iter())
            .chain(dsh_records.iter())
            .chain(grok_records.iter())
            .chain(ag_native.iter())
            .chain(
                self.gb_records
                    .iter()
                    .filter(|r| r.session_id.is_empty() || !covered_ag_cids.contains(&r.session_id)),
            )
        {
            let bot_opt = if !raw.session_id.is_empty() {
                self.session_to_bot
                    .get(&raw.session_id)
                    .or_else(|| {
                        raw.session_id
                            .strip_prefix("session-")
                            .and_then(|s| self.session_to_bot.get(s))
                    })
                    .and_then(|bid| bot_by_id.get(bid))
            } else {
                None
            };
            let (scope, bot_id, bot_name) = if let Some(b) = bot_opt {
                covered.insert(b.id.clone());
                ("tarobird".to_string(), b.id.clone(), b.name.clone())
            } else {
                (
                    "external".to_string(),
                    format!("ext:{}", raw.engine),
                    external_label(&raw.engine),
                )
            };
            let (cost_usd, unpriced) = pricing.estimate_cost_usd(
                &raw.model,
                raw.input_tokens,
                raw.output_tokens,
                raw.cached_tokens,
                raw.cache_write_tokens,
                raw.ts_ms,
                raw.recorded_cost_usd,
            );
            combined.push(RequestItem {
                id: raw.id.clone(),
                ts_ms: raw.ts_ms,
                date_key: raw.date_key.clone(),
                scope,
                bot_id,
                bot_name,
                engine: raw.engine.clone(),
                model: raw.model.clone(),
                input_tokens: raw.input_tokens,
                output_tokens: raw.output_tokens,
                cached_tokens: raw.cached_tokens,
                total_tokens: raw.total_tokens,
                ttft_ms: raw.ttft_ms,
                tps: raw.tps,
                cost_usd,
                unpriced,
                title: raw.title.clone(),
                request_count: raw.request_count,
            });
        }

        let fallback = self.load_tarobird_fallback(&bots, &covered);
        for raw in fallback {
            let (cost_usd, unpriced) = pricing.estimate_cost_usd(
                &raw.model,
                raw.input_tokens,
                raw.output_tokens,
                raw.cached_tokens,
                raw.cache_write_tokens,
                raw.ts_ms,
                raw.recorded_cost_usd,
            );
            combined.push(RequestItem {
                id: raw.id,
                ts_ms: raw.ts_ms,
                date_key: raw.date_key,
                scope: "tarobird".to_string(),
                bot_id: raw.fixed_bot_id.unwrap_or_default(),
                bot_name: raw.fixed_bot_name.unwrap_or_default(),
                engine: raw.engine,
                model: raw.model,
                input_tokens: raw.input_tokens,
                output_tokens: raw.output_tokens,
                cached_tokens: raw.cached_tokens,
                total_tokens: raw.total_tokens,
                ttft_ms: raw.ttft_ms,
                tps: raw.tps,
                cost_usd,
                unpriced,
                title: raw.title,
                request_count: raw.request_count,
            });
        }

        combined.sort_by(|a, b| b.ts_ms.cmp(&a.ts_ms));
        self.cached_bots = bots;
        self.cached_records = combined;
        self.analytics_sig = sig;
        self.analytics_ts = now;
        self.today_cache_key = (0, String::new());
    }

    pub fn observed_models(&self) -> Vec<String> {
        let set: BTreeSet<String> = self.cached_records.iter().map(|r| r.model.clone()).collect();
        set.into_iter().collect()
    }

    pub fn get_usage_summary(
        &mut self,
        pricing: &mut PricingEngine,
        scope: &str,
        range: &str,
        bot_id: &str,
        force: bool,
        cli_quota: Option<&AntigravityQuotaStatus>,
        wb_overlay: Option<&WorkBuddyCliOverlay>,
    ) -> UsageSummary {
        self.ensure_analytics(pricing, force);
        let now = now_ms();
        let min_date = min_date_for_range(range, now);
        let is_hourly = range == "today";

        let mut total_in = 0u64;
        let mut total_out = 0u64;
        let mut total_cached = 0u64;
        let mut total_tok = 0u64;
        let mut total_cost = 0.0f64;
        let mut total_reqs = 0u64;
        let mut tps_sum = 0.0f64;
        let mut tps_cnt = 0u64;
        let mut unpriced: BTreeSet<String> = BTreeSet::new();

        let mut by_model: HashMap<String, (f64, u64, u64, bool)> = HashMap::new();
        let mut by_bot: HashMap<String, BotBreakdown> = HashMap::new();
        let mut by_bucket: BTreeMap<String, SeriesPoint> = BTreeMap::new();

        for r in &self.cached_records {
            if !matches_filter(r, scope, bot_id, &min_date) {
                continue;
            }
            total_in += r.input_tokens;
            total_out += r.output_tokens;
            total_cached += r.cached_tokens;
            total_tok += r.total_tokens;
            total_cost += r.cost_usd;
            total_reqs += r.request_count.max(1);
            if let Some(v) = r.tps {
                if v > 0.0 {
                    tps_sum += v;
                    tps_cnt += 1;
                }
            }
            if r.unpriced {
                unpriced.insert(r.model.clone());
            }

            let m = by_model.entry(r.model.clone()).or_insert((0.0, 0, 0, false));
            m.0 += r.cost_usd;
            m.1 += r.total_tokens;
            m.2 += r.request_count.max(1);
            m.3 |= r.unpriced;

            let b = by_bot.entry(r.bot_id.clone()).or_insert_with(|| BotBreakdown {
                bot_id: r.bot_id.clone(),
                bot_name: r.bot_name.clone(),
                engine: r.engine.clone(),
                scope: r.scope.clone(),
                cost_usd: 0.0,
                total_tokens: 0,
                input_tokens: 0,
                output_tokens: 0,
                cached_tokens: 0,
                requests: 0,
            });
            b.cost_usd += r.cost_usd;
            b.total_tokens += r.total_tokens;
            b.input_tokens += r.input_tokens;
            b.output_tokens += r.output_tokens;
            b.cached_tokens += r.cached_tokens;
            b.requests += r.request_count.max(1);

            let key = if is_hourly {
                local_hour_key(r.ts_ms)
            } else {
                r.date_key.clone()
            };
            let label = if is_hourly {
                key.clone()
            } else {
                key.get(5..).unwrap_or(&key).to_string()
            };
            let bk = by_bucket.entry(key.clone()).or_insert_with(|| SeriesPoint {
                key,
                label,
                total_tokens: 0,
                input_tokens: 0,
                output_tokens: 0,
                cached_tokens: 0,
                requests: 0,
                cost_usd: 0.0,
            });
            bk.total_tokens += r.total_tokens;
            bk.input_tokens += r.input_tokens;
            bk.output_tokens += r.output_tokens;
            bk.cached_tokens += r.cached_tokens;
            bk.requests += r.request_count.max(1);
            bk.cost_usd += r.cost_usd;
        }

        // 连续时间轴
        let mut series = Vec::new();
        if is_hourly {
            for h in 0..24 {
                let key = format!("{h:02}:00");
                series.push(by_bucket.remove(&key).unwrap_or_else(|| SeriesPoint {
                    key: key.clone(),
                    label: key,
                    total_tokens: 0,
                    input_tokens: 0,
                    output_tokens: 0,
                    cached_tokens: 0,
                    requests: 0,
                    cost_usd: 0.0,
                }));
            }
        } else if range == "7d" || range == "30d" {
            let days: i64 = if range == "7d" { 7 } else { 30 };
            for i in (0..days).rev() {
                let key = local_date_key(now - i * 86_400_000);
                let label = key.get(5..).unwrap_or(&key).to_string();
                series.push(by_bucket.remove(&key).unwrap_or_else(|| SeriesPoint {
                    key,
                    label,
                    total_tokens: 0,
                    input_tokens: 0,
                    output_tokens: 0,
                    cached_tokens: 0,
                    requests: 0,
                    cost_usd: 0.0,
                }));
            }
        } else {
            series.extend(by_bucket.into_values());
        }

        let mut models: Vec<ModelSlice> = by_model
            .into_iter()
            .map(|(model, (cost, tok, reqs, unp))| ModelSlice {
                model,
                cost_usd: cost,
                total_tokens: tok,
                requests: reqs,
                share: if total_cost > 0.0 {
                    cost / total_cost
                } else if total_tok > 0 {
                    tok as f64 / total_tok as f64
                } else {
                    0.0
                },
                unpriced: unp,
            })
            .collect();
        models.sort_by(|a, b| {
            b.cost_usd
                .partial_cmp(&a.cost_usd)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.total_tokens.cmp(&a.total_tokens))
        });

        let mut bot_breakdown: Vec<BotBreakdown> = by_bot.into_values().collect();
        bot_breakdown.sort_by(|a, b| b.total_tokens.cmp(&a.total_tokens));

        let cache_denom = total_in + total_cached;
        let cache_hit_rate = if cache_denom > 0 {
            total_cached as f64 / cache_denom as f64
        } else {
            0.0
        };

        UsageSummary {
            generated_at: Local::now().to_rfc3339(),
            totals: UsageTotals {
                total_tokens: total_tok,
                input_tokens: total_in,
                output_tokens: total_out,
                cached_tokens: total_cached,
                total_cost_usd: (total_cost * 10000.0).round() / 10000.0,
                request_count: total_reqs,
                avg_tokens_per_request: if total_reqs > 0 {
                    total_tok / total_reqs
                } else {
                    0
                },
                cache_hit_rate,
                avg_tps: if tps_cnt > 0 {
                    Some((tps_sum / tps_cnt as f64 * 10.0).round() / 10.0)
                } else {
                    None
                },
            },
            series,
            models,
            bot_breakdown,
            unpriced_models: unpriced.into_iter().collect(),
            observed_models: self.observed_models(),
            bots: self.cached_bots.clone(),
            antigravity_quota: {
                let mut q = self.read_antigravity_quota();
                if let Some(cli) = cli_quota {
                    if cli.available && !cli.groups.is_empty() {
                        q.available = true;
                        q.groups = cli.groups.clone();
                        q.observed_at_ms = cli.observed_at_ms;
                        q.source_note = cli.source_note.clone();
                        if q.tier.is_empty() && !cli.tier.is_empty() {
                            q.tier = cli.tier.clone();
                        }
                    }
                }
                q
            },
            codex_quota: read_codex_quota(&self.paths.codex_sessions_dir, &self.paths.codex_state_db),
            workbuddy_quota: read_workbuddy_quota(&self.paths.dsh_home, wb_overlay),
        }
    }

    pub fn read_antigravity_quota(&self) -> AntigravityQuotaStatus {
        let now = now_ms();
        let mut tier = String::new();
        let mut app_version = String::new();
        let mut observed_at_ms = 0i64;
        let mut gravitybox_running = false;
        let mut groups: Vec<QuotaGroupItem> = Vec::new();

        // 1. 轻量只读 live-ide-models.json（提取 tier / appVersion / observedAt）
        let live_models_path = self.paths.gravitybox_dir.join("live-ide-models.json");
        if let Ok(text) = fs::read_to_string(&live_models_path) {
            if let Ok(val) = serde_json::from_str::<Value>(&text) {
                if let Some(t) = val.get("tier").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    tier = t.to_string();
                }
                if let Some(v) = val.get("appVersion").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    app_version = v.to_string();
                }
                if let Some(obs) = val.get("observedAt").and_then(Value::as_i64) {
                    observed_at_ms = normalize_epoch_ms(obs);
                }
            }
        }

        // 2. 轻量只读 status.json（运行态 + 模型组剩余额度百分比与重置时间）
        let status_path = self.paths.gravitybox_dir.join("status.json");
        if let Ok(text) = fs::read_to_string(&status_path) {
            if let Ok(val) = serde_json::from_str::<Value>(&text) {
                let mode = val.get("mode").and_then(Value::as_str).unwrap_or("");
                let updated_ms = val
                    .get("updatedAt")
                    .and_then(Value::as_str)
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .map(|dt| dt.timestamp_millis())
                    .unwrap_or(0);
                // 仅当 mode 非 stopped 且更新时间在 5 分钟内才判定为实时运行态
                gravitybox_running =
                    !mode.is_empty() && !mode.eq_ignore_ascii_case("stopped") && now.saturating_sub(updated_ms) <= 300_000;

                if let Some(v) = val.get("appVersion").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    app_version = v.to_string();
                }

                if let Some(envs) = val.get("environments").and_then(Value::as_array) {
                    let chosen = envs
                        .iter()
                        .find(|e| e.get("environmentId").and_then(Value::as_str) == Some("local"))
                        .or_else(|| {
                            envs.iter()
                                .find(|e| e.get("focused").and_then(Value::as_bool) == Some(true))
                        })
                        .or_else(|| envs.first());
                    if let Some(env) = chosen {
                        if let Some(t) = env.get("tier").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                            tier = t.to_string();
                        }
                        if let Some(obs) = env.get("lastQuotaObservedAt").and_then(Value::as_i64) {
                            let ms = normalize_epoch_ms(obs);
                            if ms > observed_at_ms {
                                observed_at_ms = ms;
                            }
                        }
                        if let Some(q) = env.get("quota") {
                            if let Some(st) = q.get("subscription_tier").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                                if tier.is_empty() {
                                    tier = st.to_string();
                                }
                            }
                            groups = parse_quota_groups(q, now);
                        }
                    }
                }
            }
        }

        // 3. 若 status.json 暂无模型组快照，探测 accounts/*.json 兜底
        if groups.is_empty() {
            let accounts_dir = self.paths.gravitybox_dir.join("accounts");
            if let Ok(entries) = fs::read_dir(&accounts_dir) {
                for e in entries.flatten() {
                    let p = e.path();
                    if p.extension().and_then(|s| s.to_str()) != Some("json") {
                        continue;
                    }
                    let Ok(text) = fs::read_to_string(&p) else {
                        continue;
                    };
                    let Ok(val) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    if tier.is_empty() {
                        if let Some(t) = val.get("tier").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                            tier = t.to_string();
                        }
                    }
                    if let Some(q) = val.get("quota") {
                        let parsed = parse_quota_groups(q, now);
                        if !parsed.is_empty() {
                            groups = parsed;
                            if let Some(obs) = q
                                .get("last_updated")
                                .and_then(Value::as_i64)
                                .or_else(|| val.get("lastQuotaObservedAt").and_then(Value::as_i64))
                            {
                                observed_at_ms = normalize_epoch_ms(obs);
                            }
                            break;
                        }
                    }
                }
            }
        }

        let available = !groups.is_empty();
        let source_note = if available {
            let time_label = if observed_at_ms > 0 {
                Local
                    .timestamp_millis_opt(observed_at_ms)
                    .single()
                    .map(|d| d.format("%m-%d %H:%M").to_string())
                    .unwrap_or_default()
            } else {
                String::new()
            };
            if gravitybox_running {
                if time_label.is_empty() {
                    "GravityBox 实时联动".to_string()
                } else {
                    format!("GravityBox 实时联动 · {time_label}")
                }
            } else if time_label.is_empty() {
                "GravityBox 额度快照 · 打开 GravityBox 可刷新".to_string()
            } else {
                format!("GravityBox 快照（{time_label}）· 打开 GravityBox 可刷新")
            }
        } else {
            "Token 消耗已原生直读 · 打开 GravityBox 可联动查看剩余额度百分比".to_string()
        };

        AntigravityQuotaStatus {
            available,
            gravitybox_running,
            tier,
            app_version,
            observed_at_ms,
            source_note,
            groups,
        }
    }

    pub fn get_request_ledger(
        &mut self,
        pricing: &mut PricingEngine,
        scope: &str,
        range: &str,
        bot_id: &str,
        query: &str,
        limit: usize,
        offset: usize,
    ) -> RequestLedgerPage {
        self.ensure_analytics(pricing, false);
        let min_date = min_date_for_range(range, now_ms());
        let kw = query.trim().to_lowercase();
        let filtered: Vec<&RequestItem> = self
            .cached_records
            .iter()
            .filter(|r| {
                if !matches_filter(r, scope, bot_id, &min_date) {
                    return false;
                }
                if !kw.is_empty() {
                    let hit = r.bot_name.to_lowercase().contains(&kw)
                        || r.model.to_lowercase().contains(&kw)
                        || r.engine.to_lowercase().contains(&kw)
                        || r.title.to_lowercase().contains(&kw);
                    if !hit {
                        return false;
                    }
                }
                true
            })
            .collect();

        let total = filtered.len();
        let items = filtered
            .into_iter()
            .skip(offset)
            .take(limit.clamp(10, 500))
            .cloned()
            .collect();

        RequestLedgerPage {
            total,
            limit,
            offset,
            items,
        }
    }

    /// 无头轻路径：仅增量汇总今日文件标量，绝不加载 4 万条历史明细或 120MB GravityBox 库
    fn refresh_today_light(&mut self, pricing: &mut PricingEngine, now: i64, min_interval_ms: i64) {
        let today_key = local_date_key(now);
        if self.today_light_day == today_key && now - self.today_light_ts < min_interval_ms {
            return;
        }
        pricing.reload_gravitybox_if_needed();
        if self.today_light_day != today_key {
            self.today_ag_cache.clear();
            self.today_codex_cache.clear();
            self.today_dsh_cache.clear();
            self.today_oc_stamp.clear();
            self.today_oc_by_sid.clear();
            self.usage_json_cache.clear();
        }
        let bots = self.load_bots(false);
        self.cached_bots = bots.clone();
        self.load_session_map(false);
        let today_start_ms = local_day_start_ms(now);

        let mut today_all = LiveToday {
            total_tokens: 0,
            input_tokens: 0,
            output_tokens: 0,
            cached_tokens: 0,
            cost_input: 0.0,
            cost_output: 0.0,
            cost_cache: 0.0,
            total_cost_usd: 0.0,
            request_count: 0,
            cache_hit_rate: 0.0,
        };
        let mut today_tb = today_all.clone();
        let mut today_by_bot: HashMap<String, (u64, f64, u64)> = HashMap::new();
        let mut covered_bots: HashSet<String> = HashSet::new();

        // 1. Antigravity 原生今日 transcript.jsonl（App / CLI / IDE 三端，仅 stat 过滤今日有改动的会话文件并按 conv_id 去重）
        let mut active_ag_paths: HashSet<PathBuf> = HashSet::new();
        let mut seen_today_cids: HashSet<String> = HashSet::new();
        for brain_dir in &self.paths.antigravity_brain_dirs {
            if let Ok(entries) = fs::read_dir(brain_dir) {
                for e in entries.flatten() {
                    let conv_dir = e.path();
                    if !conv_dir.is_dir() {
                        continue;
                    }
                    let Some(conv_id) = conv_dir.file_name().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    let fp = conv_dir
                        .join(".system_generated")
                        .join("logs")
                        .join("transcript.jsonl");
                    let Ok(meta) = fs::metadata(&fp) else {
                        continue;
                    };
                    let mtime_ms = meta_mtime_ms(&meta);
                    if mtime_ms < today_start_ms - 60_000 {
                        continue;
                    }
                    if !seen_today_cids.insert(conv_id.to_string()) {
                        continue;
                    }
                    let stamp = format!("{}:{mtime_ms}", meta.len());
                    active_ag_paths.insert(fp.clone());
                    let needs = self
                        .today_ag_cache
                        .get(&fp)
                        .map(|c| c.stamp != stamp)
                        .unwrap_or(true);
                    if needs {
                        let entry = self
                            .today_ag_cache
                            .entry(fp.clone())
                            .or_insert_with(|| TodayFileAgg {
                                session_id: conv_id.to_string(),
                                ..Default::default()
                            });
                        agg_antigravity_today_inc(&fp, &today_key, pricing, entry);
                        entry.stamp = stamp;
                        entry.session_id = conv_id.to_string();
                    }
                }
            }
        }
        self.today_ag_cache.retain(|k, _| active_ag_paths.contains(k));
        let mut ag_sum = TodayAggTotals::default();
        for entry in self.today_ag_cache.values() {
            if entry.totals.total_tokens == 0 {
                continue;
            }
            entry.totals.add_to_live(&mut today_all);
            if let Some(bot_id) = self.session_to_bot.get(&entry.session_id) {
                covered_bots.insert(bot_id.clone());
                entry.totals.add_to_live(&mut today_tb);
                let b = today_by_bot.entry(bot_id.clone()).or_insert((0, 0.0, 0));
                b.0 += entry.totals.total_tokens;
                b.1 += entry.totals.total_cost_usd;
                b.2 += entry.totals.request_count;
            } else {
                ag_sum.add_assign(&entry.totals);
            }
        }
        if ag_sum.total_tokens > 0 {
            today_by_bot.insert(
                "ext:antigravity".to_string(),
                (ag_sum.total_tokens, ag_sum.total_cost_usd, ag_sum.request_count),
            );
        }

        // 2. Codex 今日及跨午夜/跨日续聊活跃 jsonl
        let mut active_cx_paths: HashSet<PathBuf> = HashSet::new();
        let mut cx_candidates: HashSet<PathBuf> = HashSet::new();
        let local_now = Local::now();
        for offset_days in [0i64, 1i64] {
            let dt = local_now - chrono::Duration::days(offset_days);
            let day_dir = self
                .paths
                .codex_sessions_dir
                .join(format!("{:04}", dt.format("%Y")))
                .join(format!("{:02}", dt.format("%m")))
                .join(format!("{:02}", dt.format("%d")));
            if let Ok(entries) = fs::read_dir(&day_dir) {
                for e in entries.flatten() {
                    let fp = e.path();
                    if fp.extension().and_then(|s| s.to_str()) == Some("jsonl") {
                        cx_candidates.insert(fp);
                    }
                }
            }
        }
        for fp in load_codex_recent_rollout_paths(
            &self.paths.codex_state_db,
            (today_start_ms / 1000).saturating_sub(3600),
            40,
        ) {
            cx_candidates.insert(fp);
        }
        for fp in cx_candidates {
            let Ok(meta) = fs::metadata(&fp) else {
                continue;
            };
            let mtime_ms = meta_mtime_ms(&meta);
            if mtime_ms < today_start_ms - 60_000 {
                continue;
            }
            let stamp = format!("{}:{mtime_ms}", meta.len());
            active_cx_paths.insert(fp.clone());
            let needs = self
                .today_codex_cache
                .get(&fp)
                .map(|c| c.stamp != stamp)
                .unwrap_or(true);
            if needs {
                let entry = self.today_codex_cache.entry(fp.clone()).or_default();
                agg_codex_today_inc(&fp, &today_key, pricing, entry);
                entry.stamp = stamp;
            }
        }
        self.today_codex_cache.retain(|k, _| active_cx_paths.contains(k));
        for entry in self.today_codex_cache.values() {
            if entry.totals.total_tokens == 0 {
                continue;
            }
            entry.totals.add_to_live(&mut today_all);
            if let Some(bot_id) = self.session_to_bot.get(&entry.session_id) {
                covered_bots.insert(bot_id.clone());
                entry.totals.add_to_live(&mut today_tb);
                let b = today_by_bot.entry(bot_id.clone()).or_insert((0, 0.0, 0));
                b.0 += entry.totals.total_tokens;
                b.1 += entry.totals.total_cost_usd;
                b.2 += entry.totals.request_count;
            } else {
                let b = today_by_bot.entry("ext:codex".to_string()).or_insert((0, 0.0, 0));
                b.0 += entry.totals.total_tokens;
                b.1 += entry.totals.total_cost_usd;
                b.2 += entry.totals.request_count;
            }
        }

        // 3. OpenCode 今日 assistant 记录（单条轻量 SQL，仅扫今日）
        let oc_stamp = file_stamp(&self.paths.opencode_db);
        if oc_stamp.is_empty() {
            self.today_oc_stamp.clear();
            self.today_oc_by_sid.clear();
        } else if oc_stamp != self.today_oc_stamp {
            let mut by_sid: HashMap<String, TodayAggTotals> = HashMap::new();
            if let Some(conn) = Self::open_ro(&self.paths.opencode_db) {
                if let Ok(mut st) = conn.prepare(
                    "SELECT session_id, time_created, time_updated, data FROM session_message WHERE type='assistant' AND time_updated >= ?1",
                ) {
                    if let Ok(rows) = st.query_map([today_start_ms - 60_000], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, i64>(1).unwrap_or(0),
                            row.get::<_, i64>(2).unwrap_or(0),
                            row.get::<_, String>(3)?,
                        ))
                    }) {
                        for (sid, t_created, t_updated, data_str) in rows.flatten() {
                            let Ok(d) = serde_json::from_str::<Value>(&data_str) else {
                                continue;
                            };
                            let Some(tok) = d.get("tokens") else {
                                continue;
                            };
                            let input = val_u64(tok.get("input"));
                            let output = val_u64(tok.get("output"));
                            let reasoning = val_u64(tok.get("reasoning"));
                            let cache_read = val_u64(tok.get("cache").and_then(|c| c.get("read")));
                            let cache_write = val_u64(tok.get("cache").and_then(|c| c.get("write")));
                            let billable_out = output + reasoning;
                            let total = input + cache_read + cache_write + billable_out;
                            if total == 0 {
                                continue;
                            }
                            let time_obj = d.get("time");
                            let created = time_obj.and_then(|t| t.get("created")).and_then(Value::as_i64).unwrap_or(t_created);
                            let streamed = time_obj.and_then(|t| t.get("streamed")).and_then(Value::as_i64).unwrap_or(0);
                            let completed = time_obj
                                .and_then(|t| t.get("completed"))
                                .and_then(Value::as_i64)
                                .unwrap_or(if streamed > 0 { streamed } else { t_updated });
                            let ts_ms = if completed > 0 { completed } else { created };
                            if local_date_key(ts_ms) != today_key {
                                continue;
                            }
                            let prov = d.get("model").and_then(|m| m.get("providerID")).and_then(Value::as_str).unwrap_or("");
                            let mid = d.get("model").and_then(|m| m.get("id")).and_then(Value::as_str).unwrap_or("unknown");
                            let raw_model = if !prov.is_empty() {
                                format!("{prov}/{mid}")
                            } else {
                                mid.to_string()
                            };
                            let norm = normalize_model_id(&raw_model);
                            let rec_cost = d.get("cost").and_then(Value::as_f64).unwrap_or(0.0).max(0.0);
                            let (cost_usd, _) = pricing.estimate_cost_usd(
                                &norm,
                                input,
                                billable_out,
                                cache_read,
                                cache_write,
                                ts_ms,
                                rec_cost,
                            );
                            let p = pricing.lookup(&norm, ts_ms);
                            let e = by_sid.entry(sid).or_default();
                            e.total_tokens += total;
                            e.input_tokens += input;
                            e.output_tokens += billable_out;
                            e.cached_tokens += cache_read;
                            if p.matched {
                                e.cost_input += input as f64 * p.input / 1e6;
                                e.cost_output += billable_out as f64 * p.output / 1e6;
                                e.cost_cache += cache_read as f64 * p.cached / 1e6;
                            }
                            e.total_cost_usd += cost_usd;
                            e.request_count += 1;
                        }
                    }
                }
            }
            self.today_oc_by_sid = by_sid;
            self.today_oc_stamp = oc_stamp;
        }
        for (sid, totals) in &self.today_oc_by_sid {
            totals.add_to_live(&mut today_all);
            if let Some(bot_id) = self.session_to_bot.get(sid) {
                covered_bots.insert(bot_id.clone());
                totals.add_to_live(&mut today_tb);
                let b = today_by_bot.entry(bot_id.clone()).or_insert((0, 0.0, 0));
                b.0 += totals.total_tokens;
                b.1 += totals.total_cost_usd;
                b.2 += totals.request_count;
            } else {
                let b = today_by_bot.entry("ext:opencode".to_string()).or_insert((0, 0.0, 0));
                b.0 += totals.total_tokens;
                b.1 += totals.total_cost_usd;
                b.2 += totals.request_count;
            }
        }

        // 3.5 DeepSeek Harness 今日活跃会话缓存（基于 lastPromptAt/createdAt 严防启动重存误计入今日）
        let mut active_dsh_paths: HashSet<PathBuf> = HashSet::new();
        if let Ok(entries) = fs::read_dir(&self.paths.dsh_projcache_dir) {
            for e in entries.flatten() {
                let fp = e.path();
                if fp.extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                let Some(fname) = fp.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if fname.starts_with('.') {
                    continue;
                }
                let Ok(meta) = fs::metadata(&fp) else {
                    continue;
                };
                let mtime_ms = meta_mtime_ms(&meta);
                if mtime_ms < today_start_ms - 60_000 {
                    continue;
                }
                let stamp = format!("{}:{mtime_ms}", meta.len());
                active_dsh_paths.insert(fp.clone());
                let needs = self
                    .today_dsh_cache
                    .get(&fp)
                    .map(|(st, _, _)| st != &stamp)
                    .unwrap_or(true);
                if needs {
                    let mut tot = TodayAggTotals::default();
                    let mut sid = String::new();
                    if let Some(d) = parse_dsh_projcache(&fp, stamp.clone(), mtime_ms) {
                        sid = d.session_id;
                        if local_date_key(d.ts_ms) == today_key {
                            let (cost_usd, _) = pricing.estimate_cost_usd(
                                &d.model,
                                d.input_tokens,
                                d.output_tokens,
                                d.cached_tokens,
                                d.cache_write_tokens,
                                d.ts_ms,
                                0.0,
                            );
                            let p = pricing.lookup(&d.model, d.ts_ms);
                            tot.total_tokens = d.total_tokens;
                            tot.input_tokens = d.input_tokens;
                            tot.output_tokens = d.output_tokens;
                            tot.cached_tokens = d.cached_tokens;
                            if p.matched {
                                tot.cost_input = d.input_tokens as f64 * p.input / 1e6;
                                tot.cost_output = d.output_tokens as f64 * p.output / 1e6;
                                tot.cost_cache = d.cached_tokens as f64 * p.cached / 1e6;
                            }
                            tot.total_cost_usd = cost_usd;
                            tot.request_count = d.steps;
                        }
                    }
                    self.today_dsh_cache.insert(fp, (stamp, sid, tot));
                }
            }
        }
        self.today_dsh_cache
            .retain(|k, _| active_dsh_paths.contains(k));
        for (_, sid, totals) in self.today_dsh_cache.values() {
            if totals.total_tokens == 0 {
                continue;
            }
            totals.add_to_live(&mut today_all);
            let mapped = self.session_to_bot.get(sid).or_else(|| {
                sid.strip_prefix("session-")
                    .and_then(|s| self.session_to_bot.get(s))
            });
            if let Some(bot_id) = mapped {
                covered_bots.insert(bot_id.clone());
                totals.add_to_live(&mut today_tb);
                let b = today_by_bot.entry(bot_id.clone()).or_insert((0, 0.0, 0));
                b.0 += totals.total_tokens;
                b.1 += totals.total_cost_usd;
                b.2 += totals.request_count;
            } else {
                let b = today_by_bot
                    .entry("ext:deepseek".to_string())
                    .or_insert((0, 0.0, 0));
                b.0 += totals.total_tokens;
                b.1 += totals.total_cost_usd;
                b.2 += totals.request_count;
            }
        }

        // 4. Grok Build 今日 usage.json 回合（只读 Token 账本，不读对话正文）
        let (grok_today, _) = self.load_grok(false);
        let mut grok_tot = TodayAggTotals::default();
        for rec in grok_today.iter().filter(|r| r.date_key == today_key) {
            let (cost_usd, _) = pricing.estimate_cost_usd(
                &rec.model,
                rec.input_tokens,
                rec.output_tokens,
                rec.cached_tokens,
                rec.cache_write_tokens,
                rec.ts_ms,
                rec.recorded_cost_usd,
            );
            grok_tot.total_tokens += rec.total_tokens;
            grok_tot.input_tokens += rec.input_tokens;
            grok_tot.output_tokens += rec.output_tokens;
            grok_tot.cached_tokens += rec.cached_tokens;
            grok_tot.total_cost_usd += cost_usd;
            grok_tot.request_count += rec.request_count;
        }
        if grok_tot.total_tokens > 0 {
            grok_tot.add_to_live(&mut today_all);
            let b = today_by_bot.entry("ext:grok".to_string()).or_insert((0, 0.0, 0));
            b.0 += grok_tot.total_tokens;
            b.1 += grok_tot.total_cost_usd;
            b.2 += grok_tot.request_count;
        }

        // 5. TaroBird usage.json 兜底（仅对未由原生日志覆盖的引擎生效，避免误跳过无本地明细库的 DeepSeek 等工蜂）
        let mapped_bots: HashSet<&str> = self.session_to_bot.values().map(|s| s.as_str()).collect();
        for bot in &bots {
            if matches!(bot.engine.as_str(), "opencode" | "codex" | "antigravity")
                && mapped_bots.contains(bot.id.as_str())
            {
                covered_bots.insert(bot.id.clone());
            }
        }
        let mut active_usage_paths: HashSet<PathBuf> = HashSet::new();
        for bot in &bots {
            if covered_bots.contains(&bot.id) {
                continue;
            }
            let usage_path = self.paths.tarobird_bots_dir.join(&bot.id).join("usage.json");
            let u_stamp = file_stamp(&usage_path);
            if u_stamp.is_empty() {
                continue;
            }
            active_usage_paths.insert(usage_path.clone());
            let cached_hit = self
                .usage_json_cache
                .get(&usage_path)
                .filter(|(st, _)| st == &u_stamp)
                .map(|(_, tot)| *tot);
            let t = if let Some(tot) = cached_hit {
                tot
            } else {
                let mut tot = TodayAggTotals::default();
                if let Ok(text) = fs::read_to_string(&usage_path) {
                    if let Ok(val) = serde_json::from_str::<Value>(&text) {
                        if let Some(daily) = val.get("daily").and_then(Value::as_object) {
                            let norm = normalize_model_id(&bot.model);
                            for (_day_key, bucket) in daily {
                                let input = val_u64(bucket.get("totalInputTokens"));
                                let output = val_u64(bucket.get("totalOutputTokens"));
                                let cached = val_u64(bucket.get("totalCachedTokens"));
                                let reqs = val_u64(bucket.get("requestCount")).max(1);
                                let total = input + output + cached;
                                if total == 0 {
                                    continue;
                                }
                                let ts_ms = bucket
                                    .get("lastUpdatedAt")
                                    .and_then(Value::as_str)
                                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                                    .map(|dt| dt.timestamp_millis())
                                    .unwrap_or(now);
                                if local_date_key(ts_ms) != today_key {
                                    continue;
                                }
                                let rec_cost = bucket
                                    .get("totalCostUsd")
                                    .and_then(Value::as_f64)
                                    .unwrap_or(0.0)
                                    .max(0.0);
                                let (cost_usd, _) = pricing.estimate_cost_usd(
                                    &norm, input, output, cached, 0, ts_ms, rec_cost,
                                );
                                let p = pricing.lookup(&norm, ts_ms);
                                tot.total_tokens += total;
                                tot.input_tokens += input;
                                tot.output_tokens += output;
                                tot.cached_tokens += cached;
                                if p.matched {
                                    tot.cost_input += input as f64 * p.input / 1e6;
                                    tot.cost_output += output as f64 * p.output / 1e6;
                                    tot.cost_cache += cached as f64 * p.cached / 1e6;
                                }
                                tot.total_cost_usd += cost_usd;
                                tot.request_count += reqs;
                            }
                        }
                    }
                }
                self.usage_json_cache.insert(usage_path, (u_stamp, tot));
                tot
            };
            if t.total_tokens == 0 {
                continue;
            }
            t.add_to_live(&mut today_all);
            t.add_to_live(&mut today_tb);
            let b = today_by_bot.entry(bot.id.clone()).or_insert((0, 0.0, 0));
            b.0 += t.total_tokens;
            b.1 += t.total_cost_usd;
            b.2 += t.request_count;
        }
        self.usage_json_cache
            .retain(|k, _| active_usage_paths.contains(k));

        finalize_today_rates(&mut today_all);
        finalize_today_rates(&mut today_tb);
        self.cached_today_all = today_all;
        self.cached_today_tb = today_tb;
        self.cached_today_by_bot = today_by_bot;
        self.today_light_ts = now;
        self.today_light_day = today_key;
    }

    /// 采集原生 Antigravity（App / CLI 主会话及全部工蜂）近 35s 活跃 transcript 实时增量速率
    fn sample_antigravity_live(&mut self, now: i64) -> (f64, f64, usize) {
        let mut need_full_dir_scan = self.ag_dir_scan_ts == 0
            || now.saturating_sub(self.ag_dir_scan_ts) >= 10_000
            || self.ag_known_recent_dirs.is_empty();
        let mut next_dir_stamps: HashMap<PathBuf, i64> = HashMap::new();
        for brain_dir in &self.paths.antigravity_brain_dirs {
            let dir_mtime = fs::metadata(brain_dir).map(|m| meta_mtime_ms(&m)).unwrap_or(0);
            next_dir_stamps.insert(brain_dir.clone(), dir_mtime);
            if self.ag_brain_dir_stamps.get(brain_dir).copied() != Some(dir_mtime) {
                need_full_dir_scan = true;
            }
        }
        if need_full_dir_scan {
            let mut recent: Vec<(String, PathBuf)> = Vec::new();
            for brain_dir in &self.paths.antigravity_brain_dirs {
                if let Ok(entries) = fs::read_dir(brain_dir) {
                    for e in entries.flatten() {
                        let conv_dir = e.path();
                        if !conv_dir.is_dir() {
                            continue;
                        }
                        let Some(conv_id) = conv_dir.file_name().and_then(|s| s.to_str()) else {
                            continue;
                        };
                        let logs_dir = conv_dir.join(".system_generated").join("logs");
                        let m1 = fs::metadata(logs_dir.join("transcript.jsonl"))
                            .map(|m| meta_mtime_ms(&m))
                            .unwrap_or(0);
                        let m2 = fs::metadata(logs_dir.join("transcript_full.jsonl"))
                            .map(|m| meta_mtime_ms(&m))
                            .unwrap_or(0);
                        let latest = m1.max(m2);
                        if latest > 0 && now.saturating_sub(latest) <= 10 * 60_000 {
                            recent.push((conv_id.to_string(), conv_dir));
                        }
                    }
                }
            }
            self.ag_known_recent_dirs = recent;
            self.ag_brain_dir_stamps = next_dir_stamps;
            self.ag_dir_scan_ts = now;
        }

        let candidates = self.ag_known_recent_dirs.clone();
        let mut active_convs = 0usize;
        let mut seen_cids: HashSet<String> = HashSet::new();
        for (conv_id, conv_dir) in &candidates {
            let logs_dir = conv_dir.join(".system_generated").join("logs");
            let fp = logs_dir.join("transcript.jsonl");
            let Ok(meta) = fs::metadata(&fp) else {
                continue;
            };
            let mtime_ms = meta_mtime_ms(&meta);
            let full_fp = logs_dir.join("transcript_full.jsonl");
            let full_meta = fs::metadata(&full_fp).ok();
            let full_mtime_ms = full_meta.as_ref().map(meta_mtime_ms).unwrap_or(0);
            let latest_mtime = mtime_ms.max(full_mtime_ms);
            if now - latest_mtime > 35_000 {
                continue;
            }
            if !seen_cids.insert(conv_id.clone()) {
                continue;
            }
            if now - latest_mtime <= 18_000 {
                active_convs += 1;
            }

            let file_len = meta.len();
            let full_len = full_meta.as_ref().map(|m| m.len()).unwrap_or(0);

            if let Some(cur) = self.ag_live_cursors.get_mut(&fp) {
                let mut got_exact = false;
                if file_len > cur.offset {
                    let (exact_out, exact_in, delta_bytes, has_model_hint, model) =
                        read_ag_delta(&fp, cur.offset, file_len);
                    cur.offset = file_len;
                    cur.last_mtime_ms = latest_mtime;
                    if !model.is_empty() {
                        self.ag_live_rate.top_model = model;
                    }
                    if exact_out > 0 || exact_in > 0 {
                        self.ag_live_rate.push(now, exact_out, exact_in);
                        got_exact = true;
                    } else if delta_bytes > 0 {
                        // 尚未闭合 PLANNER_RESPONSE 时按实时字节增长折算流式活跃增量
                        let est_out = if has_model_hint {
                            (delta_bytes / 4).clamp(8, 320)
                        } else if delta_bytes >= 64 {
                            (delta_bytes / 16).clamp(4, 48)
                        } else {
                            0
                        };
                        if est_out > 0 {
                            self.ag_live_rate.push(now, est_out, (delta_bytes / 4).min(2000));
                        }
                    }
                } else if file_len < cur.offset {
                    cur.offset = file_len;
                }
                // 若 transcript.jsonl 本拍未增但 transcript_full.jsonl 有实时字节增长，补齐流式脉搏
                if !got_exact && full_len > cur.full_offset {
                    let d_full = full_len - cur.full_offset;
                    cur.full_offset = full_len;
                    cur.last_mtime_ms = latest_mtime;
                    if d_full >= 64 {
                        let est_out = (d_full / 8).clamp(6, 180);
                        self.ag_live_rate.push(now, est_out, (d_full / 4).min(2000));
                    }
                } else if full_len != cur.full_offset {
                    cur.full_offset = full_len;
                }
            } else {
                // 首次发现活跃文件：仅将最近 12 秒内的 PLANNER_RESPONSE 种子灌入窗口，零历史假尖峰
                let (seed_events, model) = seed_ag_recent_events(&fp, file_len, now - 12_000);
                if !model.is_empty() {
                    self.ag_live_rate.top_model = model;
                }
                for (ts, o, i) in seed_events {
                    self.ag_live_rate.push(ts, o, i);
                }
                self.ag_live_cursors.insert(
                    fp,
                    LiveFileCursor {
                        offset: file_len,
                        full_offset: full_len,
                        last_mtime_ms: latest_mtime,
                        ..Default::default()
                    },
                );
            }
        }
        // 清理 5 分钟未活跃的游标，保持 O(活跃会话) 极小内存
        self.ag_live_cursors
            .retain(|_, c| now.saturating_sub(c.last_mtime_ms) < 300_000);
        self.ag_live_rate.active_sessions = active_convs;
        let (out_tps, in_tps) = self.ag_live_rate.compute(now);
        (out_tps, in_tps, active_convs)
    }

    pub fn build_live_snapshot(&mut self, pricing: &mut PricingEngine) -> LiveSnapshot {
        self.build_live_snapshot_with_mode(pricing, false)
    }

    pub fn build_live_snapshot_with_mode(
        &mut self,
        pricing: &mut PricingEngine,
        headless: bool,
    ) -> LiveSnapshot {
        let now = now_ms();
        // 使用无头轻路径刷新今日汇总，绝不触发 4 万条历史明细全量加载
        let min_interval_ms = if headless { 15_000 } else { 8_000 };
        self.refresh_today_light(pricing, now, min_interval_ms);
        let bots = self.cached_bots.clone();
        let today_all = self.cached_today_all.clone();
        let today_tb = self.cached_today_tb.clone();
        let today_by_bot = self.cached_today_by_bot.clone();

        // 读取全本机活跃引擎：TaroBird + OpenCode/Codex（含未映射独立会话）+ Antigravity 原生日志
        let active_runs = self.sample_tarobird_active_runs(now);
        let native_live = self.sample_native_live(now);
        let (ag_out_tps, ag_in_tps, ag_active_convs) = self.sample_antigravity_live(now);
        let (cx_ext_tps, cx_ext_in_tps) = self.codex_ext_rate.compute(now);
        let (oc_ext_tps, oc_ext_in_tps) = self.opencode_ext_rate.compute(now);
        let (dsh_ext_tps, dsh_ext_in_tps) = self.dsh_ext_rate.compute(now);

        let mut bot_cards = Vec::with_capacity(bots.len());
        let mut agg_tps = 0.0f64;
        let mut active_count = 0usize;
        let mut stalled_count = 0usize;

        for bot in &bots {
            let run = active_runs.get(&bot.id);
            let nat = native_live.get(&bot.id);
            let is_running = run.is_some() || nat.map(|n| n.active_now).unwrap_or(false);

            let cur_stream_tok = run.map(|r| r.stream_est_tokens).unwrap_or(0)
                + nat.map(|n| n.live_part_est_tok).unwrap_or(0);
            let cur_exact_out = nat.map(|n| n.session_output).unwrap_or(0);

            let tr = self.live_trackers.entry(bot.id.clone()).or_insert_with(|| {
                let mut h = VecDeque::with_capacity(40);
                for _ in 0..32 {
                    h.push_back(0.0);
                }
                BotTracker {
                    prev_ts: now,
                    prev_stream_tok: cur_stream_tok,
                    prev_exact_out: cur_exact_out,
                    history: h,
                    ..Default::default()
                }
            });

            let dt_sec = ((now - tr.prev_ts) as f64 / 1000.0).max(0.25);
            let mut instant_tps = 0.0f64;
            if cur_exact_out > tr.prev_exact_out {
                instant_tps = (cur_exact_out - tr.prev_exact_out) as f64 / dt_sec;
                tr.last_delta_ts = now;
            } else if cur_stream_tok > tr.prev_stream_tok {
                instant_tps = (cur_stream_tok - tr.prev_stream_tok) as f64 / dt_sec;
                tr.last_delta_ts = now;
            } else if is_running {
                if let Some(n) = nat {
                    if let Some(lt) = n.last_step_tps {
                        if now - n.last_step_ts < 12_000 {
                            instant_tps = lt;
                        }
                    }
                }
            }
            instant_tps = instant_tps.clamp(0.0, 450.0);

            if instant_tps > 0.0 {
                tr.ema_tps = if tr.ema_tps > 0.0 {
                    tr.ema_tps * 0.55 + instant_tps * 0.45
                } else {
                    instant_tps
                };
            } else if is_running {
                tr.ema_tps = if tr.ema_tps > 0.6 {
                    tr.ema_tps * 0.72
                } else {
                    0.0
                };
            } else {
                tr.ema_tps = 0.0;
            }

            if let Some(n) = nat {
                if n.last_step_tps.is_some() {
                    tr.last_step_tps = n.last_step_tps;
                }
                if n.last_ttft_ms.is_some() {
                    tr.last_ttft_ms = n.last_ttft_ms;
                }
            }

            let rounded_tps = (tr.ema_tps * 10.0).round() / 10.0;
            if tr.history.len() >= 32 {
                tr.history.pop_front();
            }
            tr.history.push_back(rounded_tps);
            tr.prev_ts = now;
            tr.prev_stream_tok = cur_stream_tok;
            tr.prev_exact_out = cur_exact_out;

            let last_act = run
                .map(|r| r.updated_at)
                .unwrap_or(0)
                .max(nat.map(|n| n.last_activity_ts).unwrap_or(0))
                .max(tr.last_delta_ts);
            let silence_sec = if is_running && last_act > 0 {
                ((now - last_act).max(0) / 1000) as u64
            } else {
                0
            };
            let stalled = is_running && silence_sec >= 180;

            let (state_code, state_label) = if is_running {
                active_count += 1;
                agg_tps += rounded_tps;
                if stalled {
                    stalled_count += 1;
                    ("stalled".to_string(), format!("静默 {}m{:02}s", silence_sec / 60, silence_sec % 60))
                } else if rounded_tps >= 2.0 {
                    (
                        "streaming".to_string(),
                        if run.map(|r| r.phase.as_str()) == Some("thinking") {
                            "高速思考".to_string()
                        } else {
                            "高速输出".to_string()
                        },
                    )
                } else if silence_sec >= 60 {
                    ("waiting".to_string(), format!("等待工具/子任务 {}s", silence_sec))
                } else if run.map(|r| r.phase.as_str()) == Some("thinking") {
                    ("thinking".to_string(), "深度思考".to_string())
                } else if let Some(tool) = run.map(|r| r.current_tool.as_str()).filter(|s| !s.is_empty()) {
                    ("tool".to_string(), format!("工具 · {tool}"))
                } else {
                    ("working".to_string(), "执行中".to_string())
                }
            } else if !bot.online {
                ("offline".to_string(), "离线".to_string())
            } else {
                ("idle".to_string(), "待命".to_string())
            };

            let (t_tok, t_cost, t_reqs) = today_by_bot.get(&bot.id).copied().unwrap_or((0, 0.0, 0));
            let elapsed_sec = run
                .map(|r| ((now - r.started_at).max(0) / 1000) as u64)
                .unwrap_or(0);
            let turn_tokens = nat
                .map(|n| n.session_total)
                .filter(|&v| v > 0)
                .unwrap_or_else(|| run.map(|r| r.stream_est_tokens).unwrap_or(0));

            bot_cards.push(LiveBotCard {
                id: bot.id.clone(),
                name: bot.name.clone(),
                engine: bot.engine.clone(),
                model: bot.model.clone(),
                normalized_model: bot.normalized_model.clone(),
                online: bot.online,
                is_running,
                state: state_code,
                state_label,
                stalled,
                silence_sec,
                current_tps: rounded_tps,
                last_step_tps: tr.last_step_tps,
                last_ttft_ms: tr.last_ttft_ms,
                sparkline: tr.history.iter().copied().collect(),
                elapsed_sec,
                action_count: run.map(|r| r.action_count).unwrap_or(0),
                snippet: run.map(|r| r.snippet.clone()).unwrap_or_default(),
                turn_tokens,
                today_tokens: t_tok,
                today_cost_usd: (t_cost * 10000.0).round() / 10000.0,
                today_requests: t_reqs,
            });
        }

        // 合并本机非 TaroBird 活跃引擎（Antigravity / 独立 Codex / 独立 OpenCode）到总速率与实时卡片
        if ag_out_tps >= 0.1 || ag_active_convs > 0 {
            let cnt = ag_active_convs.max(1);
            active_count += cnt;
            agg_tps += ag_out_tps;
            let (t_tok, t_cost, t_reqs) = today_by_bot.get("ext:antigravity").copied().unwrap_or((0, 0.0, 0));
            let model_name = if self.ag_live_rate.top_model.is_empty() {
                "antigravity".to_string()
            } else {
                self.ag_live_rate.top_model.clone()
            };
            bot_cards.push(LiveBotCard {
                id: "ext:antigravity".to_string(),
                name: "Antigravity".to_string(),
                engine: "antigravity".to_string(),
                model: model_name.clone(),
                normalized_model: model_name,
                online: true,
                is_running: true,
                state: if ag_out_tps >= 2.0 { "streaming" } else { "working" }.to_string(),
                state_label: if cnt >= 2 {
                    format!("并行中 · {cnt} 会话")
                } else if ag_out_tps >= 2.0 {
                    "高速输出".to_string()
                } else {
                    "执行中".to_string()
                },
                stalled: false,
                silence_sec: 0,
                current_tps: ag_out_tps,
                last_step_tps: Some(ag_out_tps),
                last_ttft_ms: None,
                sparkline: vec![ag_out_tps; 8],
                elapsed_sec: 0,
                action_count: cnt as u64,
                snippet: String::new(),
                turn_tokens: 0,
                today_tokens: t_tok,
                today_cost_usd: (t_cost * 10000.0).round() / 10000.0,
                today_requests: t_reqs,
            });
        }
        if cx_ext_tps >= 0.1 || self.codex_ext_rate.active_sessions > 0 {
            let cnt = self.codex_ext_rate.active_sessions.max(1);
            active_count += cnt;
            agg_tps += cx_ext_tps;
            let (t_tok, t_cost, t_reqs) = today_by_bot.get("ext:codex").copied().unwrap_or((0, 0.0, 0));
            bot_cards.push(LiveBotCard {
                id: "ext:codex".to_string(),
                name: "Codex".to_string(),
                engine: "codex".to_string(),
                model: "codex".to_string(),
                normalized_model: "codex".to_string(),
                online: true,
                is_running: true,
                state: if cx_ext_tps >= 2.0 { "streaming" } else { "working" }.to_string(),
                state_label: if cx_ext_tps >= 2.0 { "高速输出" } else { "执行中" }.to_string(),
                stalled: false,
                silence_sec: 0,
                current_tps: cx_ext_tps,
                last_step_tps: Some(cx_ext_tps),
                last_ttft_ms: None,
                sparkline: vec![cx_ext_tps; 8],
                elapsed_sec: 0,
                action_count: cnt as u64,
                snippet: String::new(),
                turn_tokens: 0,
                today_tokens: t_tok,
                today_cost_usd: (t_cost * 10000.0).round() / 10000.0,
                today_requests: t_reqs,
            });
        }
        if oc_ext_tps >= 0.1 || self.opencode_ext_rate.active_sessions > 0 {
            let cnt = self.opencode_ext_rate.active_sessions.max(1);
            active_count += cnt;
            agg_tps += oc_ext_tps;
            let (t_tok, t_cost, t_reqs) = today_by_bot.get("ext:opencode").copied().unwrap_or((0, 0.0, 0));
            bot_cards.push(LiveBotCard {
                id: "ext:opencode".to_string(),
                name: "OpenCode".to_string(),
                engine: "opencode".to_string(),
                model: "opencode".to_string(),
                normalized_model: "opencode".to_string(),
                online: true,
                is_running: true,
                state: if oc_ext_tps >= 2.0 { "streaming" } else { "working" }.to_string(),
                state_label: if oc_ext_tps >= 2.0 { "高速输出" } else { "执行中" }.to_string(),
                stalled: false,
                silence_sec: 0,
                current_tps: oc_ext_tps,
                last_step_tps: Some(oc_ext_tps),
                last_ttft_ms: None,
                sparkline: vec![oc_ext_tps; 8],
                elapsed_sec: 0,
                action_count: cnt as u64,
                snippet: String::new(),
                turn_tokens: 0,
                today_tokens: t_tok,
                today_cost_usd: (t_cost * 10000.0).round() / 10000.0,
                today_requests: t_reqs,
            });
        }
        if dsh_ext_tps >= 0.1 || self.dsh_ext_rate.active_sessions > 0 {
            let cnt = self.dsh_ext_rate.active_sessions.max(1);
            active_count += cnt;
            agg_tps += dsh_ext_tps;
            let (t_tok, t_cost, t_reqs) = today_by_bot
                .get("ext:deepseek")
                .copied()
                .unwrap_or((0, 0.0, 0));
            let model_name = if self.dsh_ext_rate.top_model.is_empty() {
                "deepseek".to_string()
            } else {
                self.dsh_ext_rate.top_model.clone()
            };
            bot_cards.push(LiveBotCard {
                id: "ext:deepseek".to_string(),
                name: "DeepSeek Harness".to_string(),
                engine: "deepseek".to_string(),
                model: model_name.clone(),
                normalized_model: model_name,
                online: true,
                is_running: true,
                state: if dsh_ext_tps >= 2.0 {
                    "streaming"
                } else {
                    "working"
                }
                .to_string(),
                state_label: if cnt >= 2 {
                    format!("并行中 · {cnt} 会话")
                } else if dsh_ext_tps >= 2.0 {
                    "高速输出".to_string()
                } else {
                    "执行中".to_string()
                },
                stalled: false,
                silence_sec: 0,
                current_tps: dsh_ext_tps,
                last_step_tps: Some(dsh_ext_tps),
                last_ttft_ms: None,
                sparkline: vec![dsh_ext_tps; 8],
                elapsed_sec: 0,
                action_count: cnt as u64,
                snippet: String::new(),
                turn_tokens: 0,
                today_tokens: t_tok,
                today_cost_usd: (t_cost * 10000.0).round() / 10000.0,
                today_requests: t_reqs,
            });
        }

        bot_cards.sort_by(|a, b| {
            b.is_running
                .cmp(&a.is_running)
                .then_with(|| {
                    b.current_tps
                        .partial_cmp(&a.current_tps)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| b.today_tokens.cmp(&a.today_tokens))
                .then_with(|| a.name.cmp(&b.name))
        });

        let agg_rounded = (agg_tps * 10.0).round() / 10.0;
        let in_tps_rounded =
            ((ag_in_tps + cx_ext_in_tps + oc_ext_in_tps + dsh_ext_in_tps) * 10.0).round() / 10.0;
        let d_cache_k = if self.prev_today_cache > 0 && today_all.cached_tokens >= self.prev_today_cache {
            (today_all.cached_tokens - self.prev_today_cache) as f64 / 1000.0
        } else {
            0.0
        };
        let d_input_k = if self.prev_today_input > 0 && today_all.input_tokens >= self.prev_today_input {
            (today_all.input_tokens - self.prev_today_input) as f64 / 1000.0
        } else {
            0.0
        };
        self.prev_today_cache = today_all.cached_tokens;
        self.prev_today_input = today_all.input_tokens;

        if self.global_trend.len() >= 20 {
            self.global_trend.pop_front();
        }
        self.global_trend.push_back(TrendPoint {
            ts: now,
            tps: agg_rounded,
            cache_k: (d_cache_k * 10.0).round() / 10.0,
            input_k: (d_input_k * 10.0).round() / 10.0,
        });

        let team_stalled = active_count > 0 && stalled_count == active_count;
        let top_active = if team_stalled {
            bot_cards.iter().find(|b| b.stalled).or_else(|| bot_cards.iter().find(|b| b.is_running))
        } else {
            bot_cards.iter().find(|b| b.is_running && !b.stalled).or_else(|| bot_cards.iter().find(|b| b.is_running))
        };
        let top_name = top_active.map(|b| b.name.clone()).unwrap_or_default();
        let top_model = top_active
            .map(|b| b.normalized_model.clone())
            .unwrap_or_default();
        let top_tps = top_active.map(|b| b.current_tps).unwrap_or(0.0);

        // 原子写入灵动岛与 YASB 轻量桥接文件（含全引擎输出速率与输入吞吐）
        self.write_island_bridge(&IslandBridgePayload {
            ts: now,
            active_count,
            stalled: team_stalled,
            aggregate_tps: agg_rounded,
            output_tps: agg_rounded,
            input_tps: in_tps_rounded,
            top_bot_name: top_name.clone(),
            top_bot_tps: top_tps,
            today_tokens: today_all.total_tokens,
            today_cost_usd: today_all.total_cost_usd,
        });

        LiveSnapshot {
            ts: now,
            active_count,
            stalled_count,
            total_bots: bots.len(),
            online_bots: bots.iter().filter(|b| b.online).count(),
            aggregate_tps: agg_rounded,
            top_active_name: top_name,
            top_active_model: top_model,
            today_all,
            today_tarobird: today_tb,
            trend: self.global_trend.iter().copied().collect(),
            bots: bot_cards,
        }
    }

    fn write_island_bridge(&mut self, payload: &IslandBridgePayload) {
        // 状态变化立即落盘；无变化时每 >= 3.5s 刷新一次心跳时间戳，确保远低于 YASB 读数器 12s 新鲜度阈值
        let sig = format!(
            "{}|{}|{:.1}|{}|{:.1}|{}|{:.2}",
            payload.active_count,
            payload.stalled,
            payload.aggregate_tps,
            payload.top_bot_name,
            payload.top_bot_tps,
            payload.today_tokens,
            payload.today_cost_usd
        );
        if sig == self.last_bridge_sig && payload.ts.saturating_sub(self.last_bridge_write_ms) < 3_500 {
            return;
        }
        if let Some(parent) = self.paths.island_bridge_file.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(text) = serde_json::to_string(payload) {
            let tmp = self.paths.island_bridge_file.with_extension("json.tmp");
            if fs::write(&tmp, text).is_ok() {
                let mut renamed = false;
                for attempt in 0..3 {
                    if fs::rename(&tmp, &self.paths.island_bridge_file).is_ok() {
                        renamed = true;
                        break;
                    }
                    if attempt < 2 {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                if renamed {
                    self.last_bridge_sig = sig;
                    self.last_bridge_write_ms = payload.ts;
                }
            }
        }
    }

    fn sample_tarobird_active_runs(&mut self, now: i64) -> HashMap<String, ActiveRunSample> {
        let stamp = file_stamp(&self.paths.tarobird_db);
        if stamp.is_empty() {
            self.hub_live_stamp.clear();
            self.cached_active_runs.clear();
            self.run_journal_cache.clear();
            return HashMap::new();
        }
        // hub.sqlite 与 WAL 均未变化时直接复用缓存，零磁盘读取
        if stamp == self.hub_live_stamp {
            return self.cached_active_runs.clone();
        }

        let mut map = HashMap::new();
        let Some(conn) = Self::open_ro(&self.paths.tarobird_db) else {
            return self.cached_active_runs.clone();
        };
        // 显式匹配局部索引 messages_active_bot_turns，避免扫描整张 messages 表
        let Ok(mut st) = conn.prepare(
            "SELECT id, author_id, created_at, blocks_json FROM messages WHERE author_type='bot' AND status IN ('pending','streaming') AND status='streaming' ORDER BY created_at DESC LIMIT 20",
        ) else {
            return map;
        };
        let Ok(rows) = st.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2).unwrap_or(now),
                row.get::<_, String>(3)?,
            ))
        }) else {
            return map;
        };

        let mut active_journal_keys: HashSet<(String, String)> = HashSet::new();

        for (msg_id, bot_id, created_at, blocks_json) in rows.flatten() {
            if map.contains_key(&bot_id) {
                continue;
            }
            let Ok(blocks) = serde_json::from_str::<Value>(&blocks_json) else {
                continue;
            };
            let Some(nr) = blocks
                .as_array()
                .and_then(|a| a.first())
                .and_then(|b| b.get("extra"))
                .and_then(|e| e.get("nativeRun"))
            else {
                continue;
            };
            let phase = nr.get("phase").and_then(Value::as_str).unwrap_or("working");
            if matches!(phase, "done" | "error" | "stopped" | "interrupted" | "partial") {
                continue;
            }
            let run_id = nr.get("id").and_then(Value::as_str).unwrap_or("");
            let started_at = nr.get("startedAt").and_then(Value::as_i64).unwrap_or(created_at);
            let mut updated_at = nr.get("updatedAt").and_then(Value::as_i64).unwrap_or(created_at);
            let action_count = val_u64(nr.get("count"));
            let mut current_tool = nr
                .get("current")
                .and_then(|c| c.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let mut snippet = blocks
                .as_array()
                .and_then(|a| a.first())
                .and_then(|b| b.get("extra"))
                .and_then(|e| e.get("nativeRunThinking"))
                .and_then(|t| t.get("text"))
                .and_then(Value::as_str)
                .map(|s| tail_chars(s, 120))
                .unwrap_or_default();

            let mut est_tok = 0u64;
            if !run_id.is_empty() {
                let jkey = (msg_id.clone(), run_id.to_string());
                active_journal_keys.insert(jkey.clone());
                let cached = self
                    .run_journal_cache
                    .entry(jkey)
                    .or_insert_with(|| RunJournalCache {
                        last_seq: -1,
                        updated_at,
                        est_tok: 0,
                        current_tool: current_tool.clone(),
                        snippet: snippet.clone(),
                    });
                // 命中主键索引 (message_id, run_id, seq)，且仅增量读取 seq > last_seq 的新增日志
                if let Ok(mut jst) = conn.prepare(
                    "SELECT seq, updated_at, payload FROM run_journal WHERE message_id=?1 AND run_id=?2 AND seq > ?3 ORDER BY seq ASC",
                ) {
                    if let Ok(jrows) = jst.query_map(
                        rusqlite::params![&msg_id, run_id, cached.last_seq],
                        |r| {
                            Ok((
                                r.get::<_, i64>(0).unwrap_or(0),
                                r.get::<_, i64>(1).unwrap_or(0),
                                r.get::<_, String>(2)?,
                            ))
                        },
                    ) {
                        for (seq, u_at, p_str) in jrows.flatten() {
                            if seq > cached.last_seq {
                                cached.last_seq = seq;
                            }
                            if u_at > cached.updated_at {
                                cached.updated_at = u_at;
                            }
                            if let Ok(p) = serde_json::from_str::<Value>(&p_str) {
                                let kind = p.get("kind").and_then(Value::as_str).unwrap_or("");
                                if kind == "thinking" || kind == "text" {
                                    if let Some(txt) = p.get("text").and_then(Value::as_str) {
                                        cached.est_tok += estimate_tokens(txt);
                                        if !txt.trim().is_empty() {
                                            cached.snippet = tail_chars(txt.trim(), 120);
                                        }
                                    }
                                } else if kind == "tool" {
                                    if let Some(n) = p.get("name").and_then(Value::as_str) {
                                        cached.current_tool = n.to_string();
                                    }
                                    if let Some(inp) = p.get("input").and_then(Value::as_str) {
                                        cached.est_tok += estimate_tokens(inp) / 2;
                                    }
                                }
                            }
                        }
                    }
                }
                if cached.updated_at > updated_at {
                    updated_at = cached.updated_at;
                }
                if !cached.current_tool.is_empty() {
                    current_tool = cached.current_tool.clone();
                }
                if !cached.snippet.is_empty() {
                    snippet = cached.snippet.clone();
                }
                est_tok = cached.est_tok;
            }

            map.insert(
                bot_id,
                ActiveRunSample {
                    phase: phase.to_string(),
                    started_at,
                    updated_at,
                    action_count,
                    current_tool,
                    snippet,
                    stream_est_tokens: est_tok,
                },
            );
        }
        self.run_journal_cache
            .retain(|k, _| active_journal_keys.contains(k));
        self.hub_live_stamp = stamp;
        self.cached_active_runs = map.clone();
        map
    }

    fn sample_native_live(&mut self, now: i64) -> HashMap<String, NativeLiveSample> {
        let mut map: HashMap<String, NativeLiveSample> = HashMap::new();
        let cutoff = now - 10 * 60_000;
        let created_cutoff = now - 6 * 3_600_000;

        // OpenCode 近 10 分钟流式 part 与 assistant 消息（文件未变动时零读取；变动时按索引精准查）
        let oc_stamp = file_stamp(&self.paths.opencode_db);
        if oc_stamp.is_empty() {
            self.opencode_live_stamp.clear();
            self.cached_opencode_live.clear();
        } else if oc_stamp != self.opencode_live_stamp {
            let mut oc_map: HashMap<String, NativeLiveSample> = HashMap::new();
            if let Some(conn) = Self::open_ro(&self.paths.opencode_db) {
                let mut recent_sids: HashSet<String> = HashSet::new();
                if let Ok(mut st) = conn.prepare(
                    "SELECT session_id, time_updated, data FROM session_message WHERE time_created >= ?2 AND type='assistant' AND time_updated >= ?1 ORDER BY time_updated DESC LIMIT 30",
                ) {
                    if let Ok(rows) = st.query_map(rusqlite::params![cutoff, created_cutoff], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, i64>(1).unwrap_or(0),
                            r.get::<_, String>(2)?,
                        ))
                    }) {
                        let mut ext_totals: HashMap<String, (u64, u64, bool)> = HashMap::new();
                        for (sid, updated, dstr) in rows.flatten() {
                            let Ok(d) = serde_json::from_str::<Value>(&dstr) else {
                                continue;
                            };
                            let tok = d.get("tokens");
                            let out = val_u64(tok.and_then(|t| t.get("output")))
                                + val_u64(tok.and_then(|t| t.get("reasoning")));
                            let inp = val_u64(tok.and_then(|t| t.get("input")));
                            let cache = val_u64(
                                tok.and_then(|t| t.get("cache"))
                                    .and_then(|c| c.get("read")),
                            );
                            let t_obj = d.get("time");
                            let completed = t_obj.and_then(|t| t.get("completed")).and_then(Value::as_i64).unwrap_or(0);
                            let Some(bot_id) = self.session_to_bot.get(&sid).cloned() else {
                                // 未映射 TaroBird 的独立 OpenCode 会话也纳入全引擎实时速率
                                let e = ext_totals.entry(sid).or_insert((0, 0, false));
                                e.0 += out;
                                e.1 += inp + cache;
                                if completed == 0 && now - updated < 30_000 {
                                    e.2 = true;
                                }
                                continue;
                            };
                            recent_sids.insert(sid);
                            let entry = oc_map.entry(bot_id).or_default();
                            entry.session_output += out;
                            entry.session_total += inp + out + cache;
                            if updated > entry.last_activity_ts {
                                entry.last_activity_ts = updated;
                            }
                            let created = t_obj.and_then(|t| t.get("created")).and_then(Value::as_i64).unwrap_or(0);
                            let first = t_obj.and_then(|t| t.get("firstToken")).and_then(Value::as_i64).unwrap_or(0);
                            let streamed = t_obj.and_then(|t| t.get("streamed")).and_then(Value::as_i64).unwrap_or(0);
                            if entry.last_step_tps.is_none() && first > 0 && streamed > first && out > 0 {
                                let sec = (streamed - first) as f64 / 1000.0;
                                if sec >= 0.08 {
                                    entry.last_step_tps = Some(((out as f64 / sec).min(1500.0) * 10.0).round() / 10.0);
                                    entry.last_step_ts = streamed;
                                }
                            }
                            if entry.last_ttft_ms.is_none() && first > created && first - created < 600_000 {
                                entry.last_ttft_ms = Some((first - created) as u64);
                            }
                            if completed == 0 && now - updated < 45_000 {
                                entry.active_now = true;
                            }
                        }
                        let mut ext_active = 0usize;
                        for (sid, (tot_out, tot_in, is_act)) in ext_totals {
                            if is_act {
                                ext_active += 1;
                            }
                            if let Some((po, pi)) = self.oc_ext_cursors.get_mut(&sid) {
                                let do_ = tot_out.saturating_sub(*po);
                                let di_ = tot_in.saturating_sub(*pi);
                                *po = tot_out;
                                *pi = tot_in;
                                if do_ > 0 || di_ > 0 {
                                    self.opencode_ext_rate.push(now, do_, di_);
                                }
                            } else {
                                self.oc_ext_cursors.insert(sid, (tot_out, tot_in));
                            }
                        }
                        self.opencode_ext_rate.active_sessions = ext_active;
                    }
                }

                // 仅按活跃 session_id 走 session_part_session_message_idx 索引查询，彻底杜绝 55MB 全表扫描
                if !recent_sids.is_empty() {
                    if let Ok(mut st) = conn.prepare(
                        "SELECT time_updated, length(data) FROM session_part WHERE session_id = ?1 AND time_updated >= ?2",
                    ) {
                        let part_cutoff = now - 90_000;
                        for sid in &recent_sids {
                            let Some(bot_id) = self.session_to_bot.get(sid).cloned() else {
                                continue;
                            };
                            if let Ok(rows) =
                                st.query_map(rusqlite::params![sid, part_cutoff], |r| {
                                    Ok((
                                        r.get::<_, i64>(0).unwrap_or(0),
                                        r.get::<_, i64>(1).unwrap_or(0),
                                    ))
                                })
                            {
                                for (updated, len) in rows.flatten() {
                                    let entry = oc_map.entry(bot_id.clone()).or_default();
                                    entry.live_part_est_tok += ((len.max(0) as f64) * 0.28) as u64;
                                    if updated > entry.last_activity_ts {
                                        entry.last_activity_ts = updated;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            self.cached_opencode_live = oc_map;
            self.opencode_live_stamp = oc_stamp;
        }
        // 复用缓存时同步检查 active_now 是否因超时 45s 过期
        for (bot_id, sample) in &self.cached_opencode_live {
            let mut s = sample.clone();
            if s.active_now && now - s.last_activity_ts >= 45_000 {
                s.active_now = false;
            }
            map.insert(bot_id.clone(), s);
        }

        // Codex 今日活跃 jsonl（轻量游标增量追踪：覆盖今日目录 + state_5.sqlite 近 15 分钟活跃的老目录续聊会话）
        let local_now = Local::now();
        let today_dir = self
            .paths
            .codex_sessions_dir
            .join(format!("{:04}", local_now.format("%Y")))
            .join(format!("{:02}", local_now.format("%m")))
            .join(format!("{:02}", local_now.format("%d")));
        let mut live_cx_paths: HashSet<PathBuf> = HashSet::new();
        if let Ok(entries) = fs::read_dir(&today_dir) {
            for e in entries.flatten() {
                let fp = e.path();
                if fp.extension().and_then(|s| s.to_str()) == Some("jsonl") {
                    live_cx_paths.insert(fp);
                }
            }
        }
        for fp in load_codex_recent_rollout_paths(
            &self.paths.codex_state_db,
            (now / 1000).saturating_sub(15 * 60),
            16,
        ) {
            live_cx_paths.insert(fp);
        }
        let mut codex_ext_active = 0usize;
        for fp in live_cx_paths {
            let Ok(meta) = fs::metadata(&fp) else {
                continue;
            };
            let mtime_ms = meta_mtime_ms(&meta);
            if now - mtime_ms > 10 * 60_000 {
                continue;
            }
            let file_len = meta.len();
            let is_first = !self.codex_live_cursors.contains_key(&fp);
            let cur = self.codex_live_cursors.entry(fp.clone()).or_default();
            let mut d_out = 0u64;
            let mut d_in = 0u64;
            if file_len > cur.offset {
                advance_codex_live_cursor(&fp, cur, file_len, &mut d_out, &mut d_in);
            } else if file_len < cur.offset {
                *cur = LiveFileCursor::default();
                advance_codex_live_cursor(&fp, cur, file_len, &mut d_out, &mut d_in);
            }
            cur.last_mtime_ms = mtime_ms;

            if let Some(bot_id) = self.session_to_bot.get(&cur.session_id).cloned() {
                map.insert(
                    bot_id,
                    NativeLiveSample {
                        session_total: cur.latest_total,
                        session_output: cur.latest_output,
                        live_part_est_tok: 0,
                        last_step_tps: cur.last_step_tps,
                        last_ttft_ms: None,
                        last_step_ts: if cur.last_step_ts > 0 { cur.last_step_ts } else { mtime_ms },
                        last_activity_ts: mtime_ms,
                        active_now: now - mtime_ms < 20_000,
                    },
                );
            } else {
                // 未映射 TaroBird 的独立 Codex 会话纳入全引擎实时速率
                if !is_first && (d_out > 0 || d_in > 0) {
                    self.codex_ext_rate.push(now, d_out, d_in);
                }
                if now - mtime_ms < 20_000 {
                    codex_ext_active += 1;
                }
            }
        }
        self.codex_live_cursors
            .retain(|_, c| now.saturating_sub(c.last_mtime_ms) < 600_000);
        self.codex_ext_rate.active_sessions = codex_ext_active;

        // DeepSeek Harness 近 10 分钟活跃 session_projcache 增量游标采样
        let mut dsh_ext_active = 0usize;
        if let Ok(entries) = fs::read_dir(&self.paths.dsh_projcache_dir) {
            for e in entries.flatten() {
                let fp = e.path();
                if fp.extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                let Some(fname) = fp.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if fname.starts_with('.') {
                    continue;
                }
                let Ok(meta) = fs::metadata(&fp) else {
                    continue;
                };
                let mtime_ms = meta_mtime_ms(&meta);
                if now.saturating_sub(mtime_ms) > 10 * 60_000 {
                    continue;
                }
                let stamp = format!("{}:{mtime_ms}", meta.len());
                let is_first = !self.dsh_live_cursors.contains_key(&fp);
                let unchanged = self
                    .dsh_live_cursors
                    .get(&fp)
                    .map(|c| c.0 == stamp)
                    .unwrap_or(false);
                if unchanged {
                    if let Some(c) = self.dsh_live_cursors.get_mut(&fp) {
                        c.3 = mtime_ms;
                    }
                    if now.saturating_sub(mtime_ms) < 20_000 {
                        dsh_ext_active += 1;
                    }
                    continue;
                }

                if let Some(d) = parse_dsh_projcache(&fp, stamp.clone(), mtime_ms) {
                    let cur_out = d.output_tokens;
                    let cur_in = d.input_tokens + d.cached_tokens;
                    if is_first {
                        self.dsh_live_cursors
                            .insert(fp, (stamp, cur_out, cur_in, mtime_ms, d.model.clone(), d.tps));
                    } else if let Some(prev) = self.dsh_live_cursors.get_mut(&fp) {
                        let d_out = cur_out.saturating_sub(prev.1);
                        let d_in = cur_in.saturating_sub(prev.2);
                        prev.0 = stamp;
                        prev.1 = cur_out;
                        prev.2 = cur_in;
                        prev.3 = mtime_ms;
                        prev.4 = d.model.clone();
                        prev.5 = d.tps;
                        if d_out > 0 || d_in > 0 {
                            self.dsh_ext_rate.push(now, d_out, d_in);
                            self.dsh_ext_rate.top_model = d.model;
                        }
                    }
                    if (d.is_open && now.saturating_sub(mtime_ms) < 60_000)
                        || now.saturating_sub(mtime_ms) < 20_000
                    {
                        dsh_ext_active += 1;
                    }
                }
            }
        }
        self.dsh_live_cursors
            .retain(|_, c| now.saturating_sub(c.3) < 600_000);
        self.dsh_ext_rate.active_sessions = dsh_ext_active;

        map
    }
}

#[derive(Clone)]
struct ActiveRunSample {
    phase: String,
    started_at: i64,
    updated_at: i64,
    action_count: u64,
    current_tool: String,
    snippet: String,
    stream_est_tokens: u64,
}

#[derive(Clone, Default)]
struct NativeLiveSample {
    session_total: u64,
    session_output: u64,
    live_part_est_tok: u64,
    last_step_tps: Option<f64>,
    last_ttft_ms: Option<u64>,
    last_step_ts: i64,
    last_activity_ts: i64,
    active_now: bool,
}

fn finalize_today_rates(t: &mut LiveToday) {
    let denom = t.input_tokens + t.cached_tokens;
    t.cache_hit_rate = if denom > 0 {
        t.cached_tokens as f64 / denom as f64
    } else {
        0.0
    };
    t.cost_input = (t.cost_input * 10000.0).round() / 10000.0;
    t.cost_output = (t.cost_output * 10000.0).round() / 10000.0;
    t.cost_cache = (t.cost_cache * 10000.0).round() / 10000.0;
    t.total_cost_usd = (t.total_cost_usd * 10000.0).round() / 10000.0;
}

fn matches_filter(r: &RequestItem, scope: &str, bot_id: &str, min_date: &str) -> bool {
    if scope == "tarobird" && r.scope != "tarobird" {
        return false;
    }
    if scope == "antigravity" && r.engine != "antigravity" {
        return false;
    }
    if scope == "codex" && r.engine != "codex" {
        return false;
    }
    if scope == "deepseek" && r.engine != "deepseek" {
        return false;
    }
    if scope == "grok" && r.engine != "grok" {
        return false;
    }
    if !bot_id.is_empty() && bot_id != "all" && r.bot_id != bot_id {
        return false;
    }
    if !min_date.is_empty() && r.date_key.as_str() < min_date {
        return false;
    }
    true
}

fn min_date_for_range(range: &str, now: i64) -> String {
    match range {
        "today" => local_date_key(now),
        "7d" => local_date_key(now - 6 * 86_400_000),
        "30d" => local_date_key(now - 29 * 86_400_000),
        _ => String::new(),
    }
}

fn parse_codex_jsonl(fp: &Path, stamp: String) -> CodexFileEntry {
    let mut records = Vec::new();
    let mut session_id = String::new();
    let mut current_model = "gpt-6.3-astra".to_string();
    let mut cwd_name = "Codex 会话".to_string();
    let mut prev_in = 0u64;
    let mut prev_cached = 0u64;
    let mut prev_cw = 0u64;
    let mut prev_out = 0u64;
    let mut prev_reason = 0u64;
    let mut prev_total = 0u64;
    let mut prev_step_ts = 0i64;
    let mut last_turn_start = 0i64;
    let mut seq = 0u64;

    if let Ok(content) = fs::read_to_string(fp) {
        for line in content.lines() {
            if !line.starts_with('{') {
                continue;
            }
            let is_meta = line.contains("\"session_meta\"");
            let is_ctx = line.contains("\"turn_context\"");
            let is_tok = line.contains("\"token_count\"");
            let is_settings = line.contains("\"thread_settings_applied\"");
            let is_start = line.contains("\"task_started\"") || line.contains("\"turn_started\"");
            if !is_meta && !is_ctx && !is_tok && !is_settings && !is_start {
                continue;
            }
            let Ok(obj) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let ts_ms = obj
                .get("timestamp")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.timestamp_millis())
                .unwrap_or(0);
            let ev_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
            if ev_type == "session_meta" {
                if let Some(p) = obj.get("payload") {
                    if let Some(sid) = p.get("id").or_else(|| p.get("session_id")).and_then(Value::as_str) {
                        session_id = sid.to_string();
                    }
                    if let Some(c) = p.get("cwd").and_then(Value::as_str) {
                        if let Some(name) = Path::new(c).file_name().and_then(|s| s.to_str()) {
                            cwd_name = name.to_string();
                        }
                    }
                }
                if ts_ms > 0 {
                    last_turn_start = ts_ms;
                }
            } else if ev_type == "turn_context" {
                if let Some(p) = obj.get("payload") {
                    if let Some(m) = p.get("model").and_then(Value::as_str) {
                        current_model = m.to_string();
                    }
                }
                if ts_ms > 0 {
                    last_turn_start = ts_ms;
                }
            } else if is_start && ts_ms > 0 {
                last_turn_start = ts_ms;
            } else if ev_type == "event_msg" {
                let Some(payload) = obj.get("payload") else {
                    continue;
                };
                let p_type = payload.get("type").and_then(Value::as_str).unwrap_or("");
                if p_type == "thread_settings_applied" {
                    if let Some(m) = payload
                        .get("thread_settings")
                        .and_then(|ts| ts.get("model"))
                        .and_then(Value::as_str)
                    {
                        if !m.trim().is_empty() {
                            current_model = m.to_string();
                        }
                    }
                    continue;
                }
                if p_type != "token_count" {
                    continue;
                }
                let Some(info) = payload.get("info") else {
                    continue;
                };
                let Some(tot) = info.get("total_token_usage") else {
                    continue;
                };
                let cur_total = val_u64(tot.get("total_tokens"));
                if cur_total <= prev_total {
                    continue;
                }
                let cur_in = val_u64(tot.get("input_tokens"));
                let cur_cached = val_u64(tot.get("cached_input_tokens"));
                let cur_cw = val_u64(tot.get("cache_write_input_tokens"));
                let cur_out = val_u64(tot.get("output_tokens"));
                let cur_reason = val_u64(tot.get("reasoning_output_tokens"));

                let d_in_raw = cur_in.saturating_sub(prev_in);
                let d_cached = cur_cached.saturating_sub(prev_cached);
                let d_cw = cur_cw.saturating_sub(prev_cw);
                let d_out = cur_out.saturating_sub(prev_out);
                let d_reason = cur_reason.saturating_sub(prev_reason);
                let uncached_in = d_in_raw.saturating_sub(d_cached);
                let inc_reason = info
                    .get("last_usage_includes_reasoning")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let billable_out = if inc_reason { d_out } else { d_out + d_reason };
                let total = uncached_in + d_cached + d_cw + billable_out;

                let base_ts = if prev_step_ts > 0 && ts_ms - prev_step_ts < 300_000 {
                    prev_step_ts
                } else {
                    last_turn_start
                };
                let dur_ms = if base_ts > 0 && ts_ms > base_ts && ts_ms - base_ts < 600_000 {
                    Some(ts_ms - base_ts)
                } else {
                    None
                };
                let tps = dur_ms
                    .filter(|&ms| ms >= 200 && billable_out > 0)
                    .map(|ms| (billable_out as f64 / (ms as f64 / 1000.0) * 10.0).round() / 10.0)
                    .filter(|&v| v <= 2000.0);

                prev_in = cur_in;
                prev_cached = cur_cached;
                prev_cw = cur_cw;
                prev_out = cur_out;
                prev_reason = cur_reason;
                prev_total = cur_total;
                if ts_ms > 0 {
                    prev_step_ts = ts_ms;
                }

                if total > 0 {
                    seq += 1;
                    let ts = if ts_ms > 0 { ts_ms } else { now_ms() };
                    records.push(RawRecord {
                        id: format!("cx:{session_id}:{seq}"),
                        ts_ms: ts,
                        date_key: local_date_key(ts),
                        engine: "codex".to_string(),
                        session_id: session_id.clone(),
                        model: normalize_model_id(&current_model),
                        input_tokens: uncached_in,
                        output_tokens: billable_out,
                        cached_tokens: d_cached,
                        cache_write_tokens: d_cw,
                        total_tokens: total,
                        ttft_ms: None,
                        tps,
                        recorded_cost_usd: 0.0,
                        title: cwd_name.clone(),
                        request_count: 1,
                        fixed_bot_id: None,
                        fixed_bot_name: None,
                    });
                }
            }
        }
    }

    CodexFileEntry {
        stamp,
        session_id,
        latest_total: prev_total,
        latest_output: prev_out,
        latest_cached: prev_cached,
        records,
    }
}

fn parse_antigravity_transcript(fp: &Path, conv_id: &str, stamp: String) -> AgTranscriptEntry {
    let mut records = Vec::new();

    if let Ok(file) = fs::File::open(fp) {
        let mut reader = BufReader::with_capacity(64 * 1024, file);
        let mut line = String::new();
        let mut seq = 0u64;
        loop {
            line.clear();
            let Ok(n) = reader.read_line(&mut line) else {
                break;
            };
            if n == 0 {
                break;
            }
            if !line.contains("PLANNER_RESPONSE") {
                continue;
            }
            let Ok(obj) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if obj.get("type").and_then(Value::as_str) != Some("PLANNER_RESPONSE") {
                continue;
            }
            let input = val_u64(obj.get("input_tokens"));
            let cache_read = val_u64(obj.get("cache_read_tokens"));
            let cache_write = val_u64(obj.get("cache_write_tokens"));
            let output = val_u64(obj.get("output_tokens"));
            let total = input + cache_read + cache_write + output;
            if total == 0 {
                continue;
            }
            let Some(created_str) = obj.get("created_at").and_then(Value::as_str) else {
                continue;
            };
            let Ok(dt) = DateTime::parse_from_rfc3339(created_str) else {
                continue;
            };
            let ts_ms = dt.timestamp_millis();
            if ts_ms <= 0 {
                continue;
            }
            let raw_model = obj
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            seq += 1;
            let step_key = obj
                .get("step_index")
                .and_then(Value::as_i64)
                .map(|v| v.to_string())
                .unwrap_or_else(|| seq.to_string());
            records.push(RawRecord {
                id: format!("ag:{conv_id}:{step_key}:{ts_ms}"),
                ts_ms,
                date_key: local_date_key(ts_ms),
                engine: "antigravity".to_string(),
                session_id: conv_id.to_string(),
                model: normalize_model_id(raw_model),
                input_tokens: input,
                output_tokens: output,
                cached_tokens: cache_read,
                cache_write_tokens: cache_write,
                total_tokens: total,
                ttft_ms: None,
                tps: None,
                recorded_cost_usd: 0.0,
                title: String::new(),
                request_count: 1,
                fixed_bot_id: None,
                fixed_bot_name: None,
            });
        }
    }

    AgTranscriptEntry {
        stamp,
        conv_id: conv_id.to_string(),
        records,
    }
}

fn normalize_epoch_ms(raw: i64) -> i64 {
    if raw <= 0 {
        0
    } else if raw < 10_000_000_000 {
        raw.saturating_mul(1000)
    } else {
        raw
    }
}

fn format_reset_countdown(reset_time: &str, fallback_countdown: &str, now: i64) -> String {
    if !reset_time.is_empty() {
        if let Ok(dt) = DateTime::parse_from_rfc3339(reset_time) {
            let diff_sec = (dt.timestamp_millis() - now) / 1000;
            if diff_sec <= 0 {
                return "已到重置窗口".to_string();
            }
            let days = diff_sec / 86_400;
            let hours = (diff_sec % 86_400) / 3_600;
            let mins = (diff_sec % 3_600) / 60;
            return if days > 0 {
                format!("{days}天 {hours}小时后重置")
            } else if hours > 0 {
                format!("{hours}小时 {mins}分后重置")
            } else if mins > 0 {
                format!("{mins}分后重置")
            } else {
                "即将重置".to_string()
            };
        }
    }
    fallback_countdown.to_string()
}

fn parse_quota_groups(quota_val: &Value, now: i64) -> Vec<QuotaGroupItem> {
    let mut out = Vec::new();
    let arr = quota_val
        .get("quotaGroups")
        .or_else(|| quota_val.get("quota_groups"))
        .and_then(Value::as_array);
    let Some(groups_arr) = arr else {
        return out;
    };

    for g in groups_arr {
        let key = g
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let display_name = g
            .get("displayName")
            .or_else(|| g.get("summaryLabel"))
            .or_else(|| g.get("name"))
            .and_then(Value::as_str)
            .unwrap_or(&key)
            .to_string();
        let mut windows = Vec::new();
        if let Some(ws) = g.get("windows").and_then(Value::as_array) {
            for w in ws {
                let known = w.get("known").and_then(Value::as_bool).unwrap_or(true);
                if !known {
                    continue;
                }
                let Some(rem_raw) = w.get("remaining").and_then(Value::as_f64).filter(|v| v.is_finite()) else {
                    continue;
                };
                let pct = if rem_raw <= 1.0 {
                    (rem_raw * 100.0).clamp(0.0, 100.0)
                } else {
                    rem_raw.clamp(0.0, 100.0)
                };
                let id = w
                    .get("id")
                    .or_else(|| w.get("period"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let label = w
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or(if id == "5h" { "5 小时" } else if id == "weekly" { "每周" } else { &id })
                    .to_string();
                let reset_time = w
                    .get("resetTime")
                    .or_else(|| w.get("reset_time"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let fallback_cd = w
                    .get("resetCountdown")
                    .or_else(|| w.get("reset_countdown"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let reset_label = format_reset_countdown(&reset_time, fallback_cd, now);
                let stale = w.get("stale").and_then(Value::as_bool).unwrap_or(false)
                    || reset_label == "已到重置窗口";
                windows.push(QuotaWindowItem {
                    id,
                    label,
                    remaining_pct: (pct * 10.0).round() / 10.0,
                    reset_time,
                    reset_label,
                    stale,
                });
            }
        }
        if !windows.is_empty() {
            out.push(QuotaGroupItem {
                key,
                display_name,
                windows,
            });
        }
    }
    out
}

fn meta_mtime_ms(st: &fs::Metadata) -> i64 {
    st.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn local_day_start_ms(now_ms_val: i64) -> i64 {
    let dt = Local
        .timestamp_millis_opt(now_ms_val)
        .single()
        .unwrap_or_else(Local::now);
    let secs_since_midnight = dt.num_seconds_from_midnight() as i64;
    dt.timestamp_millis() - secs_since_midnight * 1000
}

fn agg_antigravity_today_inc(
    fp: &Path,
    today_key: &str,
    pricing: &PricingEngine,
    entry: &mut TodayFileAgg,
) {
    let Ok(mut file) = fs::File::open(fp) else {
        return;
    };
    let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if file_len < entry.offset {
        entry.offset = 0;
        entry.totals = TodayAggTotals::default();
    } else if file_len == entry.offset {
        return;
    }
    if entry.offset > 0 && file.seek(SeekFrom::Start(entry.offset)).is_err() {
        return;
    }
    let mut reader = BufReader::with_capacity(32 * 1024, file);
    let mut line = String::new();
    loop {
        line.clear();
        let Ok(n) = reader.read_line(&mut line) else {
            break;
        };
        if n == 0 {
            break;
        }
        // 半行未落盘完毕时不推进偏移，留待下轮完整读取
        if !line.ends_with('\n') {
            break;
        }
        entry.offset += n as u64;
        if !line.contains("PLANNER_RESPONSE") {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if obj.get("type").and_then(Value::as_str) != Some("PLANNER_RESPONSE") {
            continue;
        }
        let input = val_u64(obj.get("input_tokens"));
        let cached = val_u64(obj.get("cache_read_tokens"));
        let cache_write = val_u64(obj.get("cache_write_tokens"));
        let output = val_u64(obj.get("output_tokens"));
        let total = input + cached + cache_write + output;
        if total == 0 {
            continue;
        }
        let Some(created_str) = obj.get("created_at").and_then(Value::as_str) else {
            continue;
        };
        let Ok(dt) = DateTime::parse_from_rfc3339(created_str) else {
            continue;
        };
        let ts_ms = dt.timestamp_millis();
        if local_date_key(ts_ms) != today_key {
            continue;
        }
        let raw_model = obj.get("model").and_then(Value::as_str).unwrap_or("unknown");
        let norm = normalize_model_id(raw_model);
        let (cost_usd, _) = pricing.estimate_cost_usd(&norm, input, output, cached, cache_write, ts_ms, 0.0);
        let p = pricing.lookup(&norm, ts_ms);
        entry.totals.total_tokens += total;
        entry.totals.input_tokens += input;
        entry.totals.output_tokens += output;
        entry.totals.cached_tokens += cached;
        if p.matched {
            entry.totals.cost_input += input as f64 * p.input / 1e6;
            entry.totals.cost_output += output as f64 * p.output / 1e6;
            entry.totals.cost_cache += cached as f64 * p.cached / 1e6;
        }
        entry.totals.total_cost_usd += cost_usd;
        entry.totals.request_count += 1;
    }
}

fn agg_codex_today_inc(
    fp: &Path,
    today_key: &str,
    pricing: &PricingEngine,
    entry: &mut TodayFileAgg,
) {
    if entry.current_model.is_empty() {
        entry.current_model = "gpt-6.3-astra".to_string();
    }
    let Ok(mut file) = fs::File::open(fp) else {
        return;
    };
    let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if file_len < entry.offset {
        entry.offset = 0;
        entry.totals = TodayAggTotals::default();
        entry.current_model = "gpt-6.3-astra".to_string();
        entry.prev_in = 0;
        entry.prev_cached = 0;
        entry.prev_cw = 0;
        entry.prev_out = 0;
        entry.prev_reason = 0;
        entry.prev_total = 0;
    } else if file_len == entry.offset {
        return;
    }
    if entry.offset > 0 && file.seek(SeekFrom::Start(entry.offset)).is_err() {
        return;
    }
    let mut reader = BufReader::with_capacity(32 * 1024, file);
    let mut line = String::new();
    loop {
        line.clear();
        let Ok(n) = reader.read_line(&mut line) else {
            break;
        };
        if n == 0 {
            break;
        }
        // 半行未落盘完毕时不推进偏移，留待下轮完整读取
        if !line.ends_with('\n') {
            break;
        }
        entry.offset += n as u64;
        if !line.contains("token_count")
            && !line.contains("session_meta")
            && !line.contains("turn_context")
            && !line.contains("thread_settings_applied")
        {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let ev_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
        if ev_type == "session_meta" {
            if let Some(id) = obj.get("payload").and_then(|p| p.get("id")).and_then(Value::as_str) {
                entry.session_id = id.to_string();
            }
        } else if ev_type == "turn_context" {
            if let Some(m) = obj.get("payload").and_then(|p| p.get("model")).and_then(Value::as_str) {
                entry.current_model = m.to_string();
            }
        } else if ev_type == "event_msg" {
            let Some(payload) = obj.get("payload") else { continue };
            let p_type = payload.get("type").and_then(Value::as_str).unwrap_or("");
            if p_type == "thread_settings_applied" {
                if let Some(m) = payload
                    .get("thread_settings")
                    .and_then(|ts| ts.get("model"))
                    .and_then(Value::as_str)
                {
                    if !m.trim().is_empty() {
                        entry.current_model = m.to_string();
                    }
                }
                continue;
            }
            if p_type != "token_count" {
                continue;
            }
            let Some(info) = payload.get("info") else { continue };
            let Some(tu) = info.get("total_token_usage") else { continue };
            let cur_total = val_u64(tu.get("total_tokens"));
            if cur_total <= entry.prev_total {
                continue;
            }
            let cur_in = val_u64(tu.get("input_tokens"));
            let cur_cached = val_u64(tu.get("cached_input_tokens"));
            let cur_cw = val_u64(tu.get("cache_write_input_tokens"));
            let cur_out = val_u64(tu.get("output_tokens"));
            let cur_reason = val_u64(tu.get("reasoning_output_tokens"));
            let d_in_raw = cur_in.saturating_sub(entry.prev_in);
            let d_cached = cur_cached.saturating_sub(entry.prev_cached);
            let d_cw = cur_cw.saturating_sub(entry.prev_cw);
            let d_out = cur_out.saturating_sub(entry.prev_out);
            let d_reason = cur_reason.saturating_sub(entry.prev_reason);
            let uncached_in = d_in_raw.saturating_sub(d_cached);
            let inc_reason = info.get("last_usage_includes_reasoning").and_then(Value::as_bool).unwrap_or(true);
            let billable_out = if inc_reason { d_out } else { d_out + d_reason };
            let total = uncached_in + d_cached + d_cw + billable_out;
            entry.prev_in = cur_in;
            entry.prev_cached = cur_cached;
            entry.prev_cw = cur_cw;
            entry.prev_out = cur_out;
            entry.prev_reason = cur_reason;
            entry.prev_total = cur_total;
            if total == 0 {
                continue;
            }
            let ts_ms = obj
                .get("timestamp")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.timestamp_millis())
                .unwrap_or_else(now_ms);
            if local_date_key(ts_ms) != today_key {
                continue;
            }
            let norm = normalize_model_id(&entry.current_model);
            let (cost_usd, _) = pricing.estimate_cost_usd(&norm, uncached_in, billable_out, d_cached, d_cw, ts_ms, 0.0);
            let p = pricing.lookup(&norm, ts_ms);
            entry.totals.total_tokens += total;
            entry.totals.input_tokens += uncached_in;
            entry.totals.output_tokens += billable_out;
            entry.totals.cached_tokens += d_cached;
            if p.matched {
                entry.totals.cost_input += uncached_in as f64 * p.input / 1e6;
                entry.totals.cost_output += billable_out as f64 * p.output / 1e6;
                entry.totals.cost_cache += d_cached as f64 * p.cached / 1e6;
            }
            entry.totals.total_cost_usd += cost_usd;
            entry.totals.request_count += 1;
        }
    }
}

fn read_ag_delta(fp: &Path, start_offset: u64, end_len: u64) -> (u64, u64, u64, bool, String) {
    let delta = end_len.saturating_sub(start_offset);
    let mut exact_out = 0u64;
    let mut exact_in = 0u64;
    let mut has_model_hint = false;
    let mut model = String::new();
    let Ok(mut file) = fs::File::open(fp) else {
        return (0, 0, 0, false, model);
    };
    if file.seek(SeekFrom::Start(start_offset)).is_err() {
        return (0, 0, 0, false, model);
    }
    let cap = (delta as usize).min(2 * 1024 * 1024);
    let mut buf = Vec::with_capacity(cap);
    if file.take(2 * 1024 * 1024).read_to_end(&mut buf).is_err() {
        return (0, 0, 0, false, model);
    }
    let text = String::from_utf8_lossy(&buf);
    for line in text.lines() {
        if line.contains("PLANNER_RESPONSE") || line.contains("\"source\":\"MODEL\"") || line.contains("\"thinking\"") {
            has_model_hint = true;
        }
        if !line.contains("PLANNER_RESPONSE") {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if obj.get("type").and_then(Value::as_str) != Some("PLANNER_RESPONSE") {
            continue;
        }
        exact_out += val_u64(obj.get("output_tokens"));
        exact_in += val_u64(obj.get("input_tokens")) + val_u64(obj.get("cache_read_tokens"));
        if let Some(m) = obj.get("model").and_then(Value::as_str) {
            model = normalize_model_id(m);
        }
    }
    (exact_out, exact_in, delta, has_model_hint, model)
}

fn seed_ag_recent_events(fp: &Path, file_len: u64, min_ts_ms: i64) -> (Vec<(i64, u64, u64)>, String) {
    let mut out = Vec::new();
    let mut model = String::new();
    let Ok(mut file) = fs::File::open(fp) else {
        return (out, model);
    };
    let start = file_len.saturating_sub(256 * 1024);
    if start > 0 && file.seek(SeekFrom::Start(start)).is_err() {
        return (out, model);
    }
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    if start > 0 {
        let _ = reader.read_line(&mut line); // 丢弃可能截断的首行
    }
    loop {
        line.clear();
        let Ok(n) = reader.read_line(&mut line) else {
            break;
        };
        if n == 0 {
            break;
        }
        if !line.contains("PLANNER_RESPONSE") {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if obj.get("type").and_then(Value::as_str) != Some("PLANNER_RESPONSE") {
            continue;
        }
        let Some(ts_ms) = obj
            .get("created_at")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.timestamp_millis())
        else {
            continue;
        };
        if ts_ms < min_ts_ms {
            continue;
        }
        let o = val_u64(obj.get("output_tokens"));
        let i = val_u64(obj.get("input_tokens")) + val_u64(obj.get("cache_read_tokens"));
        if o > 0 || i > 0 {
            out.push((ts_ms, o, i));
        }
        if let Some(m) = obj.get("model").and_then(Value::as_str) {
            model = normalize_model_id(m);
        }
    }
    (out, model)
}

fn advance_codex_live_cursor(
    fp: &Path,
    cur: &mut LiveFileCursor,
    end_len: u64,
    d_out: &mut u64,
    d_in: &mut u64,
) {
    let Ok(mut file) = fs::File::open(fp) else {
        return;
    };
    if cur.offset > 0 && file.seek(SeekFrom::Start(cur.offset)).is_err() {
        return;
    }
    let mut reader = BufReader::with_capacity(16 * 1024, file);
    let mut line = String::new();
    loop {
        line.clear();
        let Ok(n) = reader.read_line(&mut line) else {
            break;
        };
        if n == 0 {
            break;
        }
        if !line.contains("token_count")
            && !line.contains("session_meta")
            && !line.contains("turn_context")
        {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let ts_ms = obj
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.timestamp_millis())
            .unwrap_or(0);
        let ev_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
        if ev_type == "session_meta" {
            if let Some(id) = obj.get("payload").and_then(|p| p.get("id")).and_then(Value::as_str) {
                cur.session_id = id.to_string();
            }
        } else if ev_type == "turn_context" && ts_ms > 0 {
            cur.last_turn_start = ts_ms;
        } else if ev_type == "event_msg" {
            let Some(payload) = obj.get("payload") else { continue };
            if payload.get("type").and_then(Value::as_str) != Some("token_count") {
                continue;
            }
            let Some(info) = payload.get("info") else { continue };
            let Some(tu) = info.get("total_token_usage") else { continue };
            let cur_total = val_u64(tu.get("total_tokens"));
            if cur_total <= cur.latest_total {
                continue;
            }
            let cur_in = val_u64(tu.get("input_tokens"));
            let cur_cached = val_u64(tu.get("cached_input_tokens"));
            let cur_out = val_u64(tu.get("output_tokens"));
            let cur_reason = val_u64(tu.get("reasoning_output_tokens"));
            let inc_reason = info.get("last_usage_includes_reasoning").and_then(Value::as_bool).unwrap_or(true);
            let eff_out = if inc_reason { cur_out } else { cur_out + cur_reason };

            let step_out = eff_out.saturating_sub(cur.prev_out);
            let step_in = cur_in.saturating_sub(cur.prev_in).max(cur_cached.saturating_sub(cur.prev_cached));
            *d_out += step_out;
            *d_in += step_in;

            let base_ts = if cur.prev_step_ts > 0 && ts_ms - cur.prev_step_ts < 300_000 {
                cur.prev_step_ts
            } else {
                cur.last_turn_start
            };
            if base_ts > 0 && ts_ms > base_ts && ts_ms - base_ts < 600_000 && step_out > 0 {
                let dur_ms = ts_ms - base_ts;
                if dur_ms >= 200 {
                    let tps = (step_out as f64 / (dur_ms as f64 / 1000.0) * 10.0).round() / 10.0;
                    if tps <= 2000.0 {
                        cur.last_step_tps = Some(tps);
                        cur.last_step_ts = ts_ms;
                    }
                }
            }

            cur.prev_in = cur_in;
            cur.prev_cached = cur_cached;
            cur.prev_out = eff_out;
            cur.latest_output = cur_out;
            cur.latest_total = cur_total;
            if ts_ms > 0 {
                cur.prev_step_ts = ts_ms;
            }
        }
    }
    cur.offset = end_len;
}

fn simple_file_stamp(p: &Path) -> String {
    let Ok(st) = fs::metadata(p) else {
        return String::new();
    };
    let mtime = st
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("{}:{mtime}", st.len())
}

fn collect_jsonl_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect_jsonl_files(&p, out);
        } else if p.extension().and_then(|s| s.to_str()) == Some("jsonl") {
            out.push(p);
        }
    }
}

fn external_label(engine: &str) -> String {
    match engine {
        "antigravity" => "Antigravity IDE（独立）".to_string(),
        "codex" => "Codex App（独立）".to_string(),
        "opencode" => "OpenCode（独立）".to_string(),
        "deepseek" => "DeepSeek Harness（独立）".to_string(),
        "grok" => "Grok Build（独立）".to_string(),
        other => format!("{other}（独立）"),
    }
}

fn file_stamp(p: &Path) -> String {
    let Ok(st) = fs::metadata(p) else {
        return String::new();
    };
    let mtime = st
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut wal_str = String::new();
    let wal = PathBuf::from(format!("{}-wal", p.display()));
    if let Ok(wst) = fs::metadata(&wal) {
        let wm = wst
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis())
            .unwrap_or(0);
        wal_str = format!(":{}:{wm}", wst.len());
    }
    format!("{}:{mtime}{wal_str}", st.len())
}

fn val_u64(v: Option<&Value>) -> u64 {
    v.and_then(Value::as_u64)
        .or_else(|| v.and_then(Value::as_f64).map(|f| f.max(0.0) as u64))
        .unwrap_or(0)
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub fn local_date_key(ts_ms: i64) -> String {
    Local
        .timestamp_millis_opt(ts_ms)
        .single()
        .unwrap_or_else(Local::now)
        .format("%Y-%m-%d")
        .to_string()
}

fn local_hour_key(ts_ms: i64) -> String {
    let dt = Local
        .timestamp_millis_opt(ts_ms)
        .single()
        .unwrap_or_else(Local::now);
    format!("{:02}:00", dt.hour())
}

fn estimate_tokens(text: &str) -> u64 {
    let mut cjk = 0u64;
    let mut non_ws = 0u64;
    let mut ws = 0u64;
    for ch in text.chars() {
        let code = ch as u32;
        if (0x4e00..=0x9fff).contains(&code)
            || (0x3000..=0x303f).contains(&code)
            || (0xff00..=0xffef).contains(&code)
        {
            cjk += 1;
        } else if ch.is_whitespace() {
            ws += 1;
        } else {
            non_ws += 1;
        }
    }
    ((cjk as f64) * 0.72 + (non_ws as f64) * 0.27 + (ws as f64) * 0.14).round() as u64
}

fn tail_chars(s: &str, max_chars: usize) -> String {
    let total = s.chars().count();
    if total <= max_chars {
        return s.to_string();
    }
    s.chars().skip(total - max_chars).collect()
}
