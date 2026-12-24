// Antigravity 三端原生日志采集（App / CLI / IDE）+ 本地持久归档防滚动清理 + 可选 GravityBox 历史补齐 + 官方 agy usage 额度查询

use crate::grok::{resolve_grok_home, GrokScanner, GrokTurn};
use crate::pricing::estimate_cost_usd;
use chrono::{DateTime, Local, TimeZone};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PeriodUsage {
    pub date: String,
    pub total_tokens: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub requests: u64,
    pub cost_usd: f64,
    pub cache_hit_rate: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelUsageItem {
    pub model: String,
    pub display_name: String,
    pub total_tokens: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub requests: u64,
    pub cost_usd: f64,
    pub share: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyPoint {
    pub date: String,
    pub label: String,
    pub total_tokens: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub cost_usd: f64,
    pub gemini_usd: f64,
    pub third_party_usd: f64,
    pub requests: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HourlyPoint {
    pub hour: String,
    pub total_tokens: u64,
    pub cost_usd: f64,
    pub requests: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineSlot {
    pub start_ts: i64,
    pub end_ts: i64,
    pub date: String,
    pub start_label: String,
    pub end_label: String,
    pub model: String,
    pub display_name: String,
    pub total_tokens: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub requests: u64,
    pub cost_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotaBucket {
    pub id: String,
    pub name: String,
    pub window: String,
    pub remaining_fraction: f64,
    pub reset_time: String,
    pub disabled: bool,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotaGroup {
    pub name: String,
    pub description: String,
    pub buckets: Vec<QuotaBucket>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct QuotaSnapshot {
    pub cli_available: bool,
    pub cli_path: String,
    pub status_message: String,
    pub fetched_at: i64,
    pub groups: Vec<QuotaGroup>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PoolCostBucket {
    pub gemini_usd: f64,
    pub third_party_usd: f64,
    pub gemini_tokens: u64,
    pub third_party_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PoolUsageSummary {
    pub h5: PoolCostBucket,
    pub h24: PoolCostBucket,
    pub today: PoolCostBucket,
    pub d7: PoolCostBucket,
    pub d30: PoolCostBucket,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalTelemetrySnapshot {
    pub ts: i64,
    pub app_sources: Vec<String>,
    pub scanned_files: usize,
    pub h5: PeriodUsage,
    pub h24: PeriodUsage,
    pub today: PeriodUsage,
    pub d7: PeriodUsage,
    pub d30: PeriodUsage,
    pub pool_usage: PoolUsageSummary,
    pub models_5h: Vec<ModelUsageItem>,
    pub models_24h: Vec<ModelUsageItem>,
    pub models_today: Vec<ModelUsageItem>,
    pub models_7d: Vec<ModelUsageItem>,
    pub models_30d: Vec<ModelUsageItem>,
    pub daily_30d: Vec<DailyPoint>,
    pub hourly_today: Vec<HourlyPoint>,
    pub recent_timeline: Vec<TimelineSlot>,
    pub quota: QuotaSnapshot,
    pub grok: GrokUsageSnapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GrokUsageSnapshot {
    pub available: bool,
    pub scanned_sessions: usize,
    pub source_note: String,
    pub h5: PeriodUsage,
    pub h24: PeriodUsage,
    pub today: PeriodUsage,
    pub d7: PeriodUsage,
    pub d30: PeriodUsage,
    pub models_5h: Vec<ModelUsageItem>,
    pub models_24h: Vec<ModelUsageItem>,
    pub models_today: Vec<ModelUsageItem>,
    pub models_7d: Vec<ModelUsageItem>,
    pub models_30d: Vec<ModelUsageItem>,
    pub daily_30d: Vec<DailyPoint>,
}

#[derive(Debug, Clone)]
struct UsageEvent {
    conv_id: String,
    dedup_key: String,
    ts_ms: i64,
    date_key: String,
    model_key: String,
    display_name: String,
    input_tokens: u64,
    output_tokens: u64,
    cached_tokens: u64,
    cache_write_tokens: u64,
    total_tokens: u64,
    cost_usd: f64,
}

struct CachedTranscript {
    conv_id: String,
    stamp: String,
    events: Vec<UsageEvent>,
}

/// 紧凑持久化事件元组（字段顺序：dedup_key, ts_ms, model_key, input, output, cached, cache_write）
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CompactEvent(String, i64, String, u64, u64, u64, u64);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ArchivedConv {
    last_ts_ms: i64,
    events: Vec<CompactEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct ConvArchiveFile {
    version: u32,
    conversations: HashMap<String, ArchivedConv>,
}

#[derive(Deserialize)]
struct RawTranscriptLine {
    #[serde(rename = "type")]
    ev_type: Option<String>,
    step_index: Option<i64>,
    created_at: Option<String>,
    model: Option<String>,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
}

pub struct Collector {
    home_dir: PathBuf,
    archive_path: PathBuf,
    gravitybox_db_path: PathBuf,
    file_cache: HashMap<PathBuf, CachedTranscript>,
    archive_loaded: bool,
    archive: ConvArchiveFile,
    archive_dirty: bool,
    last_archive_save_ms: i64,
    gb_stamp: String,
    gb_events_by_cid: HashMap<String, Vec<UsageEvent>>,
    last_quota_fetch_ms: i64,
    cached_quota: QuotaSnapshot,
    cached_cli_path: Option<PathBuf>,
    grok_scanner: GrokScanner,
}

impl Collector {
    pub fn new() -> Self {
        let home_dir = std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("."));
        let appdata = std::env::var("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|_| home_dir.join("AppData").join("Roaming"));
        let archive_path = appdata.join("YukeAgyPulse").join("conv-archive-v1.json");
        let gravitybox_db_path = appdata.join("GravityBox").join("usage-ledger-v2.sqlite");
        Self {
            home_dir,
            archive_path,
            gravitybox_db_path,
            file_cache: HashMap::new(),
            archive_loaded: false,
            archive: ConvArchiveFile {
                version: 1,
                conversations: HashMap::new(),
            },
            archive_dirty: false,
            last_archive_save_ms: 0,
            gb_stamp: String::new(),
            gb_events_by_cid: HashMap::new(),
            last_quota_fetch_ms: 0,
            cached_quota: QuotaSnapshot::default(),
            cached_cli_path: None,
            grok_scanner: GrokScanner::new(),
        }
    }

    fn ensure_archive_loaded(&mut self) {
        if self.archive_loaded {
            return;
        }
        self.archive_loaded = true;
        let Ok(text) = fs::read_to_string(&self.archive_path) else {
            return;
        };
        if let Ok(parsed) = serde_json::from_str::<ConvArchiveFile>(&text) {
            if parsed.version == 1 {
                self.archive = parsed;
            }
        }
    }

    fn save_archive_if_needed(&mut self, now: i64) {
        if !self.archive_dirty {
            return;
        }
        if self.last_archive_save_ms > 0 && now.saturating_sub(self.last_archive_save_ms) < 60_000 {
            return;
        }
        let retain_cutoff = now - 40 * 86_400_000;
        self.archive
            .conversations
            .retain(|_, c| c.last_ts_ms >= retain_cutoff && !c.events.is_empty());
        if let Some(parent) = self.archive_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(text) = serde_json::to_string(&self.archive) {
            let tmp = self.archive_path.with_extension("json.tmp");
            if fs::write(&tmp, text).is_ok() {
                if fs::rename(&tmp, &self.archive_path).is_ok() {
                    self.archive_dirty = false;
                    self.last_archive_save_ms = now;
                } else {
                    let _ = fs::remove_file(&tmp);
                }
            }
        }
    }

    fn refresh_gravitybox_supplement(&mut self, min_ts_ms: i64) {
        let stamp = sqlite_file_stamp(&self.gravitybox_db_path);
        if stamp.is_empty() {
            self.gb_stamp.clear();
            self.gb_events_by_cid.clear();
            return;
        }
        if stamp == self.gb_stamp {
            return;
        }
        let Ok(conn) = Connection::open_with_flags(
            &self.gravitybox_db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        ) else {
            return;
        };
        let _ = conn.busy_timeout(Duration::from_millis(800));
        let min_sec = (min_ts_ms / 1000).saturating_sub(86_400);
        let mut by_cid: HashMap<String, Vec<UsageEvent>> = HashMap::new();
        if let Ok(mut st) = conn.prepare(
            "SELECT event_key, timestamp, model, payload FROM events WHERE timestamp >= ?1",
        ) {
            if let Ok(rows) = st.query_map([min_sec], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1).unwrap_or(0),
                    row.get::<_, Option<String>>(2).ok().flatten().unwrap_or_default(),
                    row.get::<_, String>(3)?,
                ))
            }) {
                for (ek, ts_sec, model_col, payload_str) in rows.flatten() {
                    let Ok(p) = serde_json::from_str::<Value>(&payload_str) else {
                        continue;
                    };
                    let input = val_u64(p.get("input_tokens"));
                    let output = val_u64(p.get("output_tokens"));
                    let cached = val_u64(p.get("cached_tokens"));
                    let cw = val_u64(p.get("cache_write_tokens"));
                    let total = input + output + cached + cw;
                    if total == 0 {
                        continue;
                    }
                    let ts_ms = if ts_sec > 0 {
                        ts_sec * 1000
                    } else {
                        val_u64(p.get("timestamp_seconds")) as i64 * 1000
                    };
                    if ts_ms <= 0 || ts_ms < min_ts_ms {
                        continue;
                    }
                    let db_file = p.get("db_file").and_then(Value::as_str).unwrap_or("");
                    let conv_id = db_file
                        .strip_suffix(".db")
                        .or_else(|| db_file.strip_suffix(".pb"))
                        .unwrap_or(db_file)
                        .to_string();
                    let raw_model = if !model_col.is_empty() {
                        model_col
                    } else {
                        p.get("model")
                            .and_then(Value::as_str)
                            .unwrap_or("gemini-4-neon")
                            .to_string()
                    };
                    let (model_key, display_name, cost_usd) =
                        estimate_cost_usd(&raw_model, input, output, cached, cw);
                    by_cid.entry(conv_id.clone()).or_default().push(UsageEvent {
                        conv_id,
                        dedup_key: format!("gb:{ek}"),
                        ts_ms,
                        date_key: local_date_key(ts_ms),
                        model_key,
                        display_name,
                        input_tokens: input,
                        output_tokens: output,
                        cached_tokens: cached,
                        cache_write_tokens: cw,
                        total_tokens: total,
                        cost_usd,
                    });
                }
            }
        }
        self.gb_stamp = stamp;
        self.gb_events_by_cid = by_cid;
    }

    pub fn collect(&mut self, force_quota: bool, skip_quota: bool) -> LocalTelemetrySnapshot {
        let now = now_ms();
        let today_key = local_date_key(now);
        let min_d7 = local_date_key(now - 6 * 86_400_000);
        let min_d30 = local_date_key(now - 29 * 86_400_000);
        let mtime_cutoff_ms = now - 35 * 86_400_000;

        self.ensure_archive_loaded();

        let roots: [(&str, PathBuf); 3] = [
            ("App", self.home_dir.join(".gemini").join("antigravity").join("brain")),
            ("CLI", self.home_dir.join(".gemini").join("antigravity-cli").join("brain")),
            ("IDE", self.home_dir.join(".gemini").join("antigravity-ide").join("brain")),
        ];

        let mut sources_found: BTreeSet<String> = BTreeSet::new();
        let mut active_files: HashSet<PathBuf> = HashSet::new();
        let mut any_file_updated = false;

        for (label, brain_dir) in &roots {
            let Ok(entries) = fs::read_dir(brain_dir) else {
                continue;
            };
            let mut has_any_for_source = false;
            for entry in entries.flatten() {
                let conv_dir = entry.path();
                if !conv_dir.is_dir() {
                    continue;
                }
                let conv_id = entry
                    .file_name()
                    .to_str()
                    .unwrap_or_default()
                    .to_string();
                let transcript = conv_dir
                    .join(".system_generated")
                    .join("logs")
                    .join("transcript.jsonl");
                let Ok(meta) = fs::metadata(&transcript) else {
                    continue;
                };
                has_any_for_source = true;
                let mtime_ms = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                // 只扫描近 35 天有更新的对话文件，避免扫描极旧历史拖慢启动
                if mtime_ms > 0 && mtime_ms < mtime_cutoff_ms {
                    continue;
                }
                let stamp = format!("{}:{mtime_ms}", meta.len());
                active_files.insert(transcript.clone());

                let needs_parse = self
                    .file_cache
                    .get(&transcript)
                    .map(|c| c.stamp != stamp)
                    .unwrap_or(true);
                if needs_parse {
                    any_file_updated = true;
                    let events = parse_transcript_file(&transcript, &conv_id);
                    self.file_cache.insert(
                        transcript,
                        CachedTranscript {
                            conv_id,
                            stamp,
                            events,
                        },
                    );
                }
            }
            if has_any_for_source {
                sources_found.insert((*label).to_string());
            }
        }

        self.file_cache.retain(|k, _| active_files.contains(k));

        // 1. 收集当前三端磁盘上仍存在的会话（严格按 dedup_key 去重，并同步更新本地持久归档防止超过 300 会话上限后丢失）
        let mut live_by_cid: HashMap<String, Vec<UsageEvent>> = HashMap::new();
        let mut seen_live_keys: HashSet<String> = HashSet::new();
        for cached in self.file_cache.values() {
            if cached.events.is_empty() {
                continue;
            }
            let bucket = live_by_cid.entry(cached.conv_id.clone()).or_default();
            for ev in &cached.events {
                if seen_live_keys.insert(ev.dedup_key.clone()) {
                    bucket.push(ev.clone());
                }
            }
        }

        if any_file_updated || self.archive.conversations.is_empty() {
            for (cid, evs) in &live_by_cid {
                let last_ts = evs.iter().map(|e| e.ts_ms).max().unwrap_or(0);
                if last_ts < mtime_cutoff_ms {
                    continue;
                }
                let need_upsert = self
                    .archive
                    .conversations
                    .get(cid)
                    .map(|old| old.events.len() != evs.len() || old.last_ts_ms != last_ts)
                    .unwrap_or(true);
                if need_upsert {
                    let compact: Vec<CompactEvent> = evs
                        .iter()
                        .map(|e| {
                            CompactEvent(
                                e.dedup_key.clone(),
                                e.ts_ms,
                                e.model_key.clone(),
                                e.input_tokens,
                                e.output_tokens,
                                e.cached_tokens,
                                e.cache_write_tokens,
                            )
                        })
                        .collect();
                    self.archive.conversations.insert(
                        cid.clone(),
                        ArchivedConv {
                            last_ts_ms: last_ts,
                            events: compact,
                        },
                    );
                    self.archive_dirty = true;
                }
            }
            self.save_archive_if_needed(now);
        }

        // 2. 刷新可选 GravityBox 历史账本（仅用于补齐已从本地磁盘清理的会话，严格按 conv_id 去重）
        self.refresh_gravitybox_supplement(mtime_cutoff_ms);

        // 3. 三层无重合并：磁盘原生会话 > 本地持久归档 > GravityBox 历史库
        let mut all_events: Vec<UsageEvent> = Vec::new();
        let mut covered_cids: HashSet<String> = HashSet::new();
        for (cid, evs) in live_by_cid {
            covered_cids.insert(cid);
            all_events.extend(evs);
        }

        let mut supplemented_history = false;
        for (cid, arch) in &self.archive.conversations {
            if covered_cids.contains(cid) || arch.last_ts_ms < mtime_cutoff_ms {
                continue;
            }
            covered_cids.insert(cid.clone());
            for c in &arch.events {
                let total = c.3 + c.4 + c.5 + c.6;
                if total == 0 || c.1 <= 0 {
                    continue;
                }
                let (model_key, display_name, cost_usd) =
                    estimate_cost_usd(&c.2, c.3, c.4, c.5, c.6);
                all_events.push(UsageEvent {
                    conv_id: cid.clone(),
                    dedup_key: c.0.clone(),
                    ts_ms: c.1,
                    date_key: local_date_key(c.1),
                    model_key,
                    display_name,
                    input_tokens: c.3,
                    output_tokens: c.4,
                    cached_tokens: c.5,
                    cache_write_tokens: c.6,
                    total_tokens: total,
                    cost_usd,
                });
                supplemented_history = true;
            }
        }

        for (cid, evs) in &self.gb_events_by_cid {
            if !cid.is_empty() && covered_cids.contains(cid) {
                continue;
            }
            if !evs.is_empty() {
                all_events.extend(evs.iter().cloned());
                supplemented_history = true;
            }
        }
        if supplemented_history {
            sources_found.insert("历史归档".to_string());
        }

        // 跨源严格去重汇总
        let mut seen_keys: HashSet<&str> = HashSet::new();
        let cutoff_5h_ms = now - 5 * 3_600_000;
        let cutoff_24h_ms = now - 24 * 3_600_000;
        let mut h5 = PeriodUsage {
            date: "5h".to_string(),
            ..Default::default()
        };
        let mut h24 = PeriodUsage {
            date: "24h".to_string(),
            ..Default::default()
        };
        let mut today = PeriodUsage {
            date: today_key.clone(),
            ..Default::default()
        };
        let mut d7 = PeriodUsage {
            date: min_d7.clone(),
            ..Default::default()
        };
        let mut d30 = PeriodUsage {
            date: min_d30.clone(),
            ..Default::default()
        };
        let mut pool_usage = PoolUsageSummary::default();

        let mut mod_5h: HashMap<String, ModelUsageItem> = HashMap::new();
        let mut mod_24h: HashMap<String, ModelUsageItem> = HashMap::new();
        let mut mod_today: HashMap<String, ModelUsageItem> = HashMap::new();
        let mut mod_7d: HashMap<String, ModelUsageItem> = HashMap::new();
        let mut mod_30d: HashMap<String, ModelUsageItem> = HashMap::new();
        // (total_tokens, input, output, cached, cost_usd, gemini_usd, tp_usd, requests)
        let mut by_day: BTreeMap<String, (u64, u64, u64, u64, f64, f64, f64, u64)> = BTreeMap::new();
        let mut by_hour_today: [(u64, f64, u64); 24] = [(0, 0.0, 0); 24];
        let mut recent_events: Vec<&UsageEvent> = Vec::new();
        let timeline_cutoff_ms = now - 7 * 86_400_000;

        for ev in &all_events {
            if !seen_keys.insert(ev.dedup_key.as_str()) {
                continue;
            }
            if ev.date_key >= min_d30 {
                add_period(&mut d30, ev);
                add_pool_bucket(&mut pool_usage.d30, ev);
                add_model(&mut mod_30d, ev);
                let d_entry = by_day.entry(ev.date_key.clone()).or_insert((0, 0, 0, 0, 0.0, 0.0, 0.0, 0));
                d_entry.0 += ev.total_tokens;
                d_entry.1 += ev.input_tokens;
                d_entry.2 += ev.output_tokens;
                d_entry.3 += ev.cached_tokens;
                d_entry.4 += ev.cost_usd;
                if is_third_party_model(&ev.model_key) || is_third_party_model(&ev.display_name) {
                    d_entry.6 += ev.cost_usd;
                } else {
                    d_entry.5 += ev.cost_usd;
                }
                d_entry.7 += 1;
            }
            if ev.date_key >= min_d7 {
                add_period(&mut d7, ev);
                add_pool_bucket(&mut pool_usage.d7, ev);
                add_model(&mut mod_7d, ev);
            }
            if ev.ts_ms >= cutoff_24h_ms {
                add_period(&mut h24, ev);
                add_pool_bucket(&mut pool_usage.h24, ev);
                add_model(&mut mod_24h, ev);
            }
            if ev.ts_ms >= cutoff_5h_ms {
                add_period(&mut h5, ev);
                add_pool_bucket(&mut pool_usage.h5, ev);
                add_model(&mut mod_5h, ev);
            }
            if ev.ts_ms >= timeline_cutoff_ms {
                recent_events.push(ev);
            }
            if ev.date_key == today_key {
                add_period(&mut today, ev);
                add_pool_bucket(&mut pool_usage.today, ev);
                add_model(&mut mod_today, ev);
                let h = local_hour_index(ev.ts_ms);
                by_hour_today[h].0 += ev.total_tokens;
                by_hour_today[h].1 += ev.cost_usd;
                by_hour_today[h].2 += 1;
            }
        }

        let hourly_today: Vec<HourlyPoint> = by_hour_today
            .iter()
            .enumerate()
            .map(|(h, (tok, cost, reqs))| HourlyPoint {
                hour: format!("{h:02}:00"),
                total_tokens: *tok,
                cost_usd: round4(*cost),
                requests: *reqs,
            })
            .collect();

        let recent_timeline = build_timeline_slots(recent_events, 40);

        finalize_period(&mut h5);
        finalize_period(&mut h24);
        finalize_period(&mut today);
        finalize_period(&mut d7);
        finalize_period(&mut d30);
        finalize_pool_bucket(&mut pool_usage.h5);
        finalize_pool_bucket(&mut pool_usage.h24);
        finalize_pool_bucket(&mut pool_usage.today);
        finalize_pool_bucket(&mut pool_usage.d7);
        finalize_pool_bucket(&mut pool_usage.d30);

        let mut daily_30d = Vec::with_capacity(30);
        for i in (0..30).rev() {
            let dk = local_date_key(now - i * 86_400_000);
            let label = dk.get(5..).unwrap_or(&dk).to_string();
            let (tok, inp, out, cac, cost, g_usd, tp_usd, reqs) =
                by_day.get(&dk).copied().unwrap_or((0, 0, 0, 0, 0.0, 0.0, 0.0, 0));
            daily_30d.push(DailyPoint {
                date: dk,
                label,
                total_tokens: tok,
                input_tokens: inp,
                output_tokens: out,
                cached_tokens: cac,
                cost_usd: round4(cost),
                gemini_usd: round4(g_usd),
                third_party_usd: round4(tp_usd),
                requests: reqs,
            });
        }

        let quota = if skip_quota {
            if self.cached_quota.fetched_at > 0 {
                self.cached_quota.clone()
            } else {
                QuotaSnapshot {
                    cli_available: false,
                    cli_path: String::new(),
                    status_message: "正在查询 Antigravity 剩余额度...".to_string(),
                    fetched_at: 0,
                    groups: Vec::new(),
                }
            }
        } else {
            self.fetch_quota(force_quota, now)
        };

        LocalTelemetrySnapshot {
            ts: now,
            app_sources: sources_found.into_iter().collect(),
            scanned_files: self.file_cache.len(),
            h5,
            h24,
            today,
            d7,
            d30,
            pool_usage,
            models_5h: finalize_models(mod_5h),
            models_24h: finalize_models(mod_24h),
            models_today: finalize_models(mod_today),
            models_7d: finalize_models(mod_7d),
            models_30d: finalize_models(mod_30d),
            daily_30d,
            hourly_today,
            recent_timeline,
            quota,
            grok: self.collect_grok(now, &today_key, &min_d7, &min_d30),
        }
    }

    fn collect_grok(&mut self, now: i64, today_key: &str, min_d7: &str, min_d30: &str) -> GrokUsageSnapshot {
        let home = resolve_grok_home(&self.home_dir);
        let (turns, scanned) = self.grok_scanner.scan(&home);
        summarize_grok_turns(&turns, scanned, now, today_key, min_d7, min_d30)
    }

    fn detect_cli_path(&mut self) -> Option<PathBuf> {
        if let Some(p) = &self.cached_cli_path {
            if p.exists() {
                return Some(p.clone());
            }
        }
        // 1. 标准用户安装路径 %LOCALAPPDATA%\agy\bin\agy.exe
        if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
            let candidate = PathBuf::from(local_app).join("agy").join("bin").join("agy.exe");
            if candidate.exists() {
                self.cached_cli_path = Some(candidate.clone());
                return Some(candidate);
            }
        }
        // 2. 从 PATH 环境变量中检索 agy.exe
        if let Ok(path_env) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_env) {
                let candidate = dir.join("agy.exe");
                if candidate.exists() {
                    self.cached_cli_path = Some(candidate.clone());
                    return Some(candidate);
                }
            }
        }
        None
    }

    fn fetch_quota(&mut self, force: bool, now: i64) -> QuotaSnapshot {
        if !force && self.last_quota_fetch_ms > 0 && now - self.last_quota_fetch_ms < 60_000 {
            return self.cached_quota.clone();
        }
        let Some(cli_path) = self.detect_cli_path() else {
            let snap = QuotaSnapshot {
                cli_available: false,
                cli_path: String::new(),
                status_message: "未检测到 Antigravity CLI，当前仅统计 Token 消耗".to_string(),
                fetched_at: now,
                groups: Vec::new(),
            };
            self.last_quota_fetch_ms = now;
            self.cached_quota = snap.clone();
            return snap;
        };

        let result = run_agy_usage_json(&cli_path, Duration::from_secs(12));
        let snap = match result {
            Ok(groups) => QuotaSnapshot {
                cli_available: true,
                cli_path: cli_path.to_string_lossy().to_string(),
                status_message: "已连接 Antigravity 官方额度接口".to_string(),
                fetched_at: now,
                groups,
            },
            Err(err_msg) => {
                // 若此前有成功快照且本次只是瞬时超时，保留旧快照以免闪烁
                if self.cached_quota.cli_available && !self.cached_quota.groups.is_empty() && !force {
                    let mut fallback = self.cached_quota.clone();
                    fallback.status_message = format!("沿用上次额度缓存（{err_msg}）");
                    fallback
                } else {
                    QuotaSnapshot {
                        cli_available: false,
                        cli_path: cli_path.to_string_lossy().to_string(),
                        status_message: err_msg,
                        fetched_at: now,
                        groups: Vec::new(),
                    }
                }
            }
        };

        self.last_quota_fetch_ms = now;
        self.cached_quota = snap.clone();
        snap
    }
}

fn parse_transcript_file(path: &Path, conv_id: &str) -> Vec<UsageEvent> {
    let mut out = Vec::new();
    let Ok(file) = File::open(path) else {
        return out;
    };
    let reader = BufReader::new(file);
    for (idx, line_res) in reader.lines().enumerate() {
        let Ok(line) = line_res else {
            continue;
        };
        // 严格只统计模型真实调用 PLANNER_RESPONSE，排除系统 CHECKPOINT 摘要行以免误计为 Neon
        if !line.starts_with('{') || !line.contains("PLANNER_RESPONSE") || !line.contains("_tokens") {
            continue;
        }
        let Ok(row) = serde_json::from_str::<RawTranscriptLine>(&line) else {
            continue;
        };
        if row.ev_type.as_deref() != Some("PLANNER_RESPONSE") {
            continue;
        }
        let input = row.input_tokens.unwrap_or(0);
        let output = row.output_tokens.unwrap_or(0);
        let cached = row.cache_read_tokens.unwrap_or(0);
        let cw = row.cache_write_tokens.unwrap_or(0);
        let total = input + output + cached + cw;
        if total == 0 {
            continue;
        }
        let ts_ms = row
            .created_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.timestamp_millis())
            .unwrap_or(0);
        if ts_ms <= 0 {
            continue;
        }
        let raw_model = row.model.as_deref().unwrap_or("gemini-4-neon");
        let (model_key, display_name, cost_usd) =
            estimate_cost_usd(raw_model, input, output, cached, cw);
        let step = row.step_index.unwrap_or(idx as i64);
        out.push(UsageEvent {
            conv_id: conv_id.to_string(),
            dedup_key: format!("{conv_id}:{step}:{ts_ms}"),
            ts_ms,
            date_key: local_date_key(ts_ms),
            model_key,
            display_name,
            input_tokens: input,
            output_tokens: output,
            cached_tokens: cached,
            cache_write_tokens: cw,
            total_tokens: total,
            cost_usd,
        });
    }
    out
}

fn sqlite_file_stamp(p: &Path) -> String {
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

fn run_agy_usage_json(cli_path: &Path, timeout: Duration) -> Result<Vec<QuotaGroup>, String> {
    let mut child = Command::new(cli_path)
        .args(["usage", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("无法启动 agy CLI：{e}"))?;

    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("查询配额超时，请检查网络代理".to_string());
                }
                std::thread::sleep(Duration::from_millis(80));
            }
            Err(e) => {
                let _ = child.kill();
                return Err(format!("等待 agy CLI 失败：{e}"));
            }
        }
    }

    let output = child
        .wait_with_output()
        .map_err(|e| format!("读取 agy CLI 输出失败：{e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();

    if !output.status.success() && stdout.is_empty() {
        let reason = if stderr.to_lowercase().contains("login") || stderr.to_lowercase().contains("auth") {
            "Antigravity CLI 尚未登录账号".to_string()
        } else if !stderr.is_empty() {
            format!("CLI 返回错误：{}", truncate_str(&stderr, 60))
        } else {
            "CLI 执行失败".to_string()
        };
        return Err(reason);
    }

    let root: Value = serde_json::from_str(&stdout)
        .map_err(|_| "CLI 输出格式暂不兼容或未登录".to_string())?;
    let groups_val = root
        .get("command")
        .and_then(|c| c.get("data"))
        .and_then(|d| d.get("groups"))
        .and_then(Value::as_array)
        .ok_or_else(|| "未返回配额分组数据".to_string())?;

    let mut groups = Vec::new();
    for g in groups_val {
        let name = g
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("模型分组")
            .to_string();
        let description = g
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut buckets = Vec::new();
        if let Some(arr) = g.get("buckets").and_then(Value::as_array) {
            for b in arr {
                buckets.push(QuotaBucket {
                    id: b.get("id").and_then(Value::as_str).unwrap_or("").to_string(),
                    name: b.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                    window: b.get("window").and_then(Value::as_str).unwrap_or("").to_string(),
                    remaining_fraction: b
                        .get("remaining_fraction")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0)
                        .clamp(0.0, 1.0),
                    reset_time: b
                        .get("reset_time")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    disabled: b.get("disabled").and_then(Value::as_bool).unwrap_or(false),
                    description: b
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                });
            }
        }
        groups.push(QuotaGroup {
            name,
            description,
            buckets,
        });
    }

    Ok(groups)
}

pub fn is_third_party_model(model_key: &str) -> bool {
    let s = model_key.to_lowercase();
    s.contains("claude")
        || s.contains("gpt")
        || s.contains("opus")
        || s.contains("sonnet")
        || s.contains("haiku")
}

fn add_pool_bucket(b: &mut PoolCostBucket, ev: &UsageEvent) {
    if is_third_party_model(&ev.model_key) || is_third_party_model(&ev.display_name) {
        b.third_party_usd += ev.cost_usd;
        b.third_party_tokens += ev.total_tokens;
    } else {
        b.gemini_usd += ev.cost_usd;
        b.gemini_tokens += ev.total_tokens;
    }
}

fn finalize_pool_bucket(b: &mut PoolCostBucket) {
    b.gemini_usd = round4(b.gemini_usd);
    b.third_party_usd = round4(b.third_party_usd);
}

fn summarize_grok_turns(
    turns: &[GrokTurn],
    scanned_sessions: usize,
    now: i64,
    today_key: &str,
    min_d7: &str,
    min_d30: &str,
) -> GrokUsageSnapshot {
    let mut snap = GrokUsageSnapshot {
        available: !turns.is_empty(),
        scanned_sessions,
        source_note: if turns.is_empty() {
            "未读到 Grok Build 本地 usage.json。套餐剩余额度不写在这些文件里。".to_string()
        } else {
            "来自本机 Grok Build 会话 usage.json 的 Token 记录；套餐剩余额度不在本地日志中。".to_string()
        },
        h5: PeriodUsage {
            date: "5h".to_string(),
            ..Default::default()
        },
        h24: PeriodUsage {
            date: "24h".to_string(),
            ..Default::default()
        },
        today: PeriodUsage {
            date: today_key.to_string(),
            ..Default::default()
        },
        d7: PeriodUsage {
            date: min_d7.to_string(),
            ..Default::default()
        },
        d30: PeriodUsage {
            date: min_d30.to_string(),
            ..Default::default()
        },
        ..Default::default()
    };

    let cutoff_5h = now - 5 * 3_600_000;
    let cutoff_24h = now - 24 * 3_600_000;
    let mut mod_5h = HashMap::new();
    let mut mod_24h = HashMap::new();
    let mut mod_today = HashMap::new();
    let mut mod_7d = HashMap::new();
    let mut mod_30d = HashMap::new();
    let mut by_day: BTreeMap<String, (u64, u64, u64, u64, f64, u64)> = BTreeMap::new();

    for turn in turns {
        let (model_key, display_name, priced) = estimate_cost_usd(
            &turn.model,
            turn.input_tokens,
            turn.output_tokens,
            turn.cached_tokens,
            turn.cache_write_tokens,
        );
        let cost = if turn.recorded_cost_usd > 0.0 {
            turn.recorded_cost_usd
        } else {
            priced
        };
        let ev = UsageEvent {
            conv_id: turn.session_id.clone(),
            dedup_key: format!("grok:{}:{}", turn.session_id, turn.turn_number),
            ts_ms: turn.ts_ms,
            date_key: local_date_key(turn.ts_ms),
            model_key,
            display_name,
            input_tokens: turn.input_tokens,
            output_tokens: turn.output_tokens,
            cached_tokens: turn.cached_tokens.saturating_add(turn.cache_write_tokens),
            cache_write_tokens: turn.cache_write_tokens,
            total_tokens: turn.total_tokens,
            cost_usd: cost,
        };
        if ev.date_key.as_str() >= min_d30 {
            add_grok_period(&mut snap.d30, &ev, turn.request_count);
            add_model(&mut mod_30d, &ev);
            let day = by_day.entry(ev.date_key.clone()).or_insert((0, 0, 0, 0, 0.0, 0));
            day.0 += ev.total_tokens;
            day.1 += ev.input_tokens;
            day.2 += ev.output_tokens;
            day.3 += ev.cached_tokens;
            day.4 += ev.cost_usd;
            day.5 += turn.request_count.max(1);
        }
        if ev.date_key.as_str() >= min_d7 {
            add_grok_period(&mut snap.d7, &ev, turn.request_count);
            add_model(&mut mod_7d, &ev);
        }
        if ev.ts_ms >= cutoff_24h {
            add_grok_period(&mut snap.h24, &ev, turn.request_count);
            add_model(&mut mod_24h, &ev);
        }
        if ev.ts_ms >= cutoff_5h {
            add_grok_period(&mut snap.h5, &ev, turn.request_count);
            add_model(&mut mod_5h, &ev);
        }
        if ev.date_key == today_key {
            add_grok_period(&mut snap.today, &ev, turn.request_count);
            add_model(&mut mod_today, &ev);
        }
    }

    finalize_period(&mut snap.h5);
    finalize_period(&mut snap.h24);
    finalize_period(&mut snap.today);
    finalize_period(&mut snap.d7);
    finalize_period(&mut snap.d30);
    snap.models_5h = finalize_models(mod_5h);
    snap.models_24h = finalize_models(mod_24h);
    snap.models_today = finalize_models(mod_today);
    snap.models_7d = finalize_models(mod_7d);
    snap.models_30d = finalize_models(mod_30d);

    for i in (0..30).rev() {
        let dk = local_date_key(now - i * 86_400_000);
        let label = dk.get(5..).unwrap_or(&dk).to_string();
        let (tok, inp, out, cac, cost, reqs) = by_day.get(&dk).copied().unwrap_or((0, 0, 0, 0, 0.0, 0));
        snap.daily_30d.push(DailyPoint {
            date: dk,
            label,
            total_tokens: tok,
            input_tokens: inp,
            output_tokens: out,
            cached_tokens: cac,
            cost_usd: round4(cost),
            gemini_usd: 0.0,
            third_party_usd: 0.0,
            requests: reqs,
        });
    }
    snap
}

fn add_grok_period(p: &mut PeriodUsage, ev: &UsageEvent, requests: u64) {
    p.total_tokens += ev.total_tokens;
    p.input_tokens += ev.input_tokens;
    p.output_tokens += ev.output_tokens;
    p.cached_tokens += ev.cached_tokens;
    p.requests += requests.max(1);
    p.cost_usd += ev.cost_usd;
}

fn add_period(p: &mut PeriodUsage, ev: &UsageEvent) {
    p.total_tokens += ev.total_tokens;
    p.input_tokens += ev.input_tokens;
    p.output_tokens += ev.output_tokens;
    p.cached_tokens += ev.cached_tokens;
    p.requests += 1;
    p.cost_usd += ev.cost_usd;
}

fn finalize_period(p: &mut PeriodUsage) {
    let denom = p.input_tokens + p.cached_tokens;
    p.cache_hit_rate = if denom > 0 {
        p.cached_tokens as f64 / denom as f64
    } else {
        0.0
    };
    p.cost_usd = round4(p.cost_usd);
}

fn add_model(map: &mut HashMap<String, ModelUsageItem>, ev: &UsageEvent) {
    let entry = map
        .entry(ev.model_key.clone())
        .or_insert_with(|| ModelUsageItem {
            model: ev.model_key.clone(),
            display_name: ev.display_name.clone(),
            total_tokens: 0,
            input_tokens: 0,
            output_tokens: 0,
            cached_tokens: 0,
            requests: 0,
            cost_usd: 0.0,
            share: 0.0,
        });
    entry.total_tokens += ev.total_tokens;
    entry.input_tokens += ev.input_tokens;
    entry.output_tokens += ev.output_tokens;
    entry.cached_tokens += ev.cached_tokens;
    entry.requests += 1;
    entry.cost_usd += ev.cost_usd;
}

fn finalize_models(map: HashMap<String, ModelUsageItem>) -> Vec<ModelUsageItem> {
    let total_tok: u64 = map.values().map(|m| m.total_tokens).sum();
    let mut items: Vec<ModelUsageItem> = map
        .into_values()
        .map(|mut m| {
            m.cost_usd = round4(m.cost_usd);
            m.share = if total_tok > 0 {
                m.total_tokens as f64 / total_tok as f64
            } else {
                0.0
            };
            m
        })
        .collect();
    items.sort_by(|a, b| b.total_tokens.cmp(&a.total_tokens));
    items
}

fn round4(v: f64) -> f64 {
    (v * 10000.0).round() / 10000.0
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn local_date_key(ts_ms: i64) -> String {
    Local
        .timestamp_millis_opt(ts_ms)
        .single()
        .unwrap_or_else(Local::now)
        .format("%Y-%m-%d")
        .to_string()
}

fn local_hour_index(ts_ms: i64) -> usize {
    use chrono::Timelike;
    Local
        .timestamp_millis_opt(ts_ms)
        .single()
        .unwrap_or_else(Local::now)
        .hour() as usize
}

fn local_hm(ts_ms: i64) -> String {
    Local
        .timestamp_millis_opt(ts_ms)
        .single()
        .unwrap_or_else(Local::now)
        .format("%H:%M")
        .to_string()
}

/// 将单轮调用按时间顺序归并为可读的活跃用量时段（同一模型间隔 <= 15 分钟自动合并为一个时间段）
fn build_timeline_slots(mut events: Vec<&UsageEvent>, max_items: usize) -> Vec<TimelineSlot> {
    if events.is_empty() {
        return Vec::new();
    }
    events.sort_by_key(|e| e.ts_ms);
    let gap_ms: i64 = 15 * 60_000;
    let mut slots: Vec<TimelineSlot> = Vec::new();

    for ev in events {
        let merge_with_last = slots.last().map(|last| {
            last.date == ev.date_key
                && last.model == ev.model_key
                && ev.ts_ms.saturating_sub(last.end_ts) <= gap_ms
                && ev.ts_ms.saturating_sub(last.start_ts) <= 60 * 60_000
        }).unwrap_or(false);

        if merge_with_last {
            if let Some(last) = slots.last_mut() {
                last.end_ts = ev.ts_ms;
                last.end_label = local_hm(ev.ts_ms);
                last.total_tokens += ev.total_tokens;
                last.input_tokens += ev.input_tokens;
                last.output_tokens += ev.output_tokens;
                last.cached_tokens += ev.cached_tokens;
                last.requests += 1;
                last.cost_usd += ev.cost_usd;
            }
        } else {
            let hm = local_hm(ev.ts_ms);
            slots.push(TimelineSlot {
                start_ts: ev.ts_ms,
                end_ts: ev.ts_ms,
                date: ev.date_key.clone(),
                start_label: hm.clone(),
                end_label: hm,
                model: ev.model_key.clone(),
                display_name: ev.display_name.clone(),
                total_tokens: ev.total_tokens,
                input_tokens: ev.input_tokens,
                output_tokens: ev.output_tokens,
                cached_tokens: ev.cached_tokens,
                requests: 1,
                cost_usd: ev.cost_usd,
            });
        }
    }

    for s in &mut slots {
        s.cost_usd = round4(s.cost_usd);
    }
    slots.reverse();
    slots.truncate(max_items);
    slots
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push_str("...");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn third_party_model_detection() {
        assert!(is_third_party_model("claude-opus-5-5"));
        assert!(is_third_party_model("Claude Sonnet 5.5"));
        assert!(is_third_party_model("gpt-oss-120b"));
        assert!(is_third_party_model("haiku-3.5"));
        assert!(!is_third_party_model("gemini-4-neon"));
        assert!(!is_third_party_model("gemini-4-carbon"));
    }

    #[test]
    fn h5_window_and_dual_pool_aggregation() {
        let now: i64 = 1_797_700_000_000;
        let cutoff_5h = now - 5 * 3_600_000;
        let events = vec![
            UsageEvent {
                conv_id: "c1".into(),
                dedup_key: "k1".into(),
                ts_ms: now - 3_600_000,
                date_key: "2026-12-20".into(),
                model_key: "gemini-4-neon".into(),
                display_name: "Gemini 4 Neon".into(),
                input_tokens: 1000,
                output_tokens: 500,
                cached_tokens: 0,
                cache_write_tokens: 0,
                total_tokens: 1500,
                cost_usd: 12.34567,
            },
            UsageEvent {
                conv_id: "c1".into(),
                dedup_key: "k2".into(),
                ts_ms: now - 7_200_000,
                date_key: "2026-12-20".into(),
                model_key: "claude-sonnet-5-5".into(),
                display_name: "Claude Sonnet 5.5".into(),
                input_tokens: 200,
                output_tokens: 100,
                cached_tokens: 0,
                cache_write_tokens: 0,
                total_tokens: 300,
                cost_usd: 1.5,
            },
            UsageEvent {
                conv_id: "c2".into(),
                dedup_key: "k3".into(),
                ts_ms: now - 6 * 3_600_000,
                date_key: "2026-12-20".into(),
                model_key: "gemini-4-carbon".into(),
                display_name: "Gemini 4 Carbon".into(),
                input_tokens: 5000,
                output_tokens: 1000,
                cached_tokens: 0,
                cache_write_tokens: 0,
                total_tokens: 6000,
                cost_usd: 50.0,
            },
        ];

        let mut h5 = PeriodUsage::default();
        let mut h5_pool = PoolCostBucket::default();
        for ev in &events {
            if ev.ts_ms >= cutoff_5h {
                add_period(&mut h5, ev);
                add_pool_bucket(&mut h5_pool, ev);
            }
        }
        finalize_period(&mut h5);
        finalize_pool_bucket(&mut h5_pool);

        assert_eq!(h5.total_tokens, 1800);
        assert_eq!(h5.requests, 2);
        assert_eq!(h5_pool.gemini_tokens, 1500);
        assert_eq!(h5_pool.third_party_tokens, 300);
        assert!((h5_pool.gemini_usd - 12.3457).abs() < 1e-6);
        assert!((h5_pool.third_party_usd - 1.5).abs() < 1e-6);
    }
}
