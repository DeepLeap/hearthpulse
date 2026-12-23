// 与可 | YUKE 算力脉搏 — 家庭组云端看板与同口径 Antigravity 上云同步模块
// 说明：
// 1. 复用 %APPDATA%\YukeAgyPulse 下的 device.json / prefs.json / conv-archive-v1.json，无缝承接既有设备标识与历史归档；
// 2. 采用与轻量家庭版 100% 同口径的 Antigravity 扫描、计价与 agy usage --json 官方实时配额查询，避免触发云端防回滚告警；
// 3. 原生 WinHTTP 封装自动适配代理与直连，响应读取上限设为 8 MB 以完整接收多设备 /api/overview 数据。

use crate::crypto::hmac_sha256_hex;
use crate::telemetry::{AntigravityQuotaStatus, QuotaGroupItem, QuotaWindowItem};
use chrono::{DateTime, Local, TimeZone, Timelike};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::c_void;
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, Read};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_NO_PROXY,
    WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_HTTP_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const CLIENT_VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "-pulse");
static NONCE_SEQ: AtomicU64 = AtomicU64::new(1);

// ==================== 1. 云端配置与前端返回结构 ====================

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FamilyCloudConfig {
    #[serde(default)]
    pub cloud_url: String,
    #[serde(default)]
    pub admin_pass: String,
    #[serde(default)]
    pub sync_path: String,
    #[serde(default)]
    pub sign_secret: String,
    #[serde(default)]
    pub sync_enabled: bool,
    #[serde(default)]
    pub member_name: String,
}

impl FamilyCloudConfig {
    pub fn has_sync_config(&self) -> bool {
        !self.cloud_url.trim().is_empty()
            && !self.sync_path.trim().is_empty()
            && !self.sign_secret.trim().is_empty()
    }

    pub fn has_admin_pass(&self) -> bool {
        !self.admin_pass.trim().is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FamilySyncStatus {
    pub configured: bool,
    pub enabled: bool,
    pub state: String, // "idle" | "ok" | "error" | "disabled" | "unconfigured"
    pub message: String,
    pub last_sync_ts: i64,
    pub device_id: String,
    pub member_name: String,
    pub cloud_alias: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct FamilyConfigPublic {
    pub cloud_url: String,
    pub has_admin_pass: bool,
    pub has_sync_config: bool,
    pub sync_enabled: bool,
    pub device_id: String,
    pub member_name: String,
    pub hostname: String,
    pub username: String,
    pub lite_client_path: String,
    pub sync_status: FamilySyncStatus,
}

#[derive(Debug, Clone, Serialize)]
pub struct FamilyOverviewEnvelope {
    pub overview: Value,
    pub local_device_id: String,
    pub sync: FamilySyncStatus,
    pub config: FamilyConfigPublic,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct LocalMemberPrefs {
    #[serde(default)]
    member_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DeviceIdentityFile {
    device_id: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
struct BootstrapDeployInfo {
    #[serde(default)]
    cloud_url: String,
    #[serde(default)]
    admin_pass: String,
    #[serde(default)]
    sync_path: String,
    #[serde(default)]
    sign_secret: String,
}

// ==================== 2. 与轻量家庭版同口径的数据结构 ====================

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
    pub models_today: Vec<ModelUsageItem>,
    pub models_7d: Vec<ModelUsageItem>,
    pub models_30d: Vec<ModelUsageItem>,
    pub daily_30d: Vec<DailyPoint>,
    pub hourly_today: Vec<HourlyPoint>,
    pub recent_timeline: Vec<TimelineSlot>,
    pub quota: QuotaSnapshot,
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

/// 紧凑持久化事件元组（字段顺序与家庭版 conv-archive-v1.json 严格一致）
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

// ==================== 3. 家庭组核心服务（独立锁，不阻塞实时脉搏） ====================

pub struct SyncJob {
    pub config: FamilyCloudConfig,
    pub device_id: String,
    pub hostname: String,
    pub username: String,
    pub member_name: String,
    pub snapshot: LocalTelemetrySnapshot,
    pub fingerprint: String,
}

pub struct FamilyService {
    config_path: PathBuf,
    agy_config_dir: PathBuf,
    config: FamilyCloudConfig,
    device_id: String,
    hostname: String,
    username: String,
    lite_client_path: String,
    collector: AgyCollector,
    last_status: FamilySyncStatus,
    last_synced_sig: String,
    last_sync_attempt_ms: i64,
}

impl FamilyService {
    pub fn new(data_dir: &Path) -> Self {
        let appdata = std::env::var("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("."));
        let agy_config_dir = appdata.join("YukeAgyPulse");
        let _ = fs::create_dir_all(&agy_config_dir);

        let hostname = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "Windows-PC".to_string());
        let username = std::env::var("USERNAME")
            .or_else(|_| std::env::var("USER"))
            .unwrap_or_else(|_| "user".to_string());

        let config_path = data_dir.join("family-cloud.json");
        let mut config = load_or_bootstrap_config(data_dir, &config_path);

        // 继承 %APPDATA%\YukeAgyPulse\device.json，确保沿用既有设备 ID 不重复创建
        let device_id = load_or_create_device_id(&agy_config_dir, &hostname, &username);

        // 优先使用 family-cloud.json 的昵称，其次继承 prefs.json，最后兜底 USERNAME
        if config.member_name.trim().is_empty() {
            config.member_name = load_member_name(&agy_config_dir, &username);
        } else {
            config.member_name = config.member_name.trim().to_string();
        }

        let lite_client_path = detect_lite_client_path(data_dir);
        let configured = config.has_sync_config();
        let state = if !configured {
            "unconfigured"
        } else if !config.sync_enabled {
            "disabled"
        } else {
            "idle"
        };
        let message = if !configured {
            "未配置上报参数".to_string()
        } else if !config.sync_enabled {
            "已暂停本机自动上报".to_string()
        } else {
            "等待首次同步".to_string()
        };

        let last_status = FamilySyncStatus {
            configured,
            enabled: config.sync_enabled,
            state: state.to_string(),
            message,
            last_sync_ts: 0,
            device_id: device_id.clone(),
            member_name: config.member_name.clone(),
            cloud_alias: String::new(),
        };

        let collector = AgyCollector::new(&agy_config_dir);

        Self {
            config_path,
            agy_config_dir,
            config,
            device_id,
            hostname,
            username,
            lite_client_path,
            collector,
            last_status,
            last_synced_sig: String::new(),
            last_sync_attempt_ms: 0,
        }
    }

    pub fn config_snapshot(&self) -> FamilyCloudConfig {
        self.config.clone()
    }

    pub fn device_id(&self) -> String {
        self.device_id.clone()
    }

    pub fn sync_status(&self) -> FamilySyncStatus {
        self.last_status.clone()
    }

    pub fn lite_client_path(&self) -> String {
        self.lite_client_path.clone()
    }

    pub fn public_config(&self) -> FamilyConfigPublic {
        FamilyConfigPublic {
            cloud_url: self.config.cloud_url.clone(),
            has_admin_pass: self.config.has_admin_pass(),
            has_sync_config: self.config.has_sync_config(),
            sync_enabled: self.config.sync_enabled,
            device_id: self.device_id.clone(),
            member_name: self.config.member_name.clone(),
            hostname: self.hostname.clone(),
            username: self.username.clone(),
            lite_client_path: self.lite_client_path.clone(),
            sync_status: self.last_status.clone(),
        }
    }

    pub fn save_config(
        &mut self,
        cloud_url: String,
        admin_pass: Option<String>,
        clear_pass: Option<bool>,
        sync_enabled: bool,
        member_name: String,
    ) -> Result<FamilyConfigPublic, String> {
        let trimmed_url = cloud_url.trim().trim_end_matches('/').to_string();
        if !trimmed_url.is_empty()
            && !trimmed_url.starts_with("https://")
            && !trimmed_url.starts_with("http://")
        {
            return Err("云端地址须以 https:// 或 http:// 开头".to_string());
        }

        self.config.cloud_url = trimmed_url;
        if clear_pass == Some(true) {
            self.config.admin_pass.clear();
        } else if let Some(pw) = admin_pass {
            let trimmed_pw = pw.trim().to_string();
            if !trimmed_pw.is_empty() {
                self.config.admin_pass = trimmed_pw;
            }
        }
        self.config.sync_enabled = sync_enabled;

        let clean_name = member_name.trim().chars().take(40).collect::<String>();
        let effective_name = if clean_name.is_empty() {
            self.username.clone()
        } else {
            clean_name.clone()
        };
        self.config.member_name = effective_name.clone();

        // 同步保存至 family-cloud.json 与 %APPDATA%\YukeAgyPulse\prefs.json
        persist_config(&self.config_path, &self.config)?;
        save_member_prefs(&self.agy_config_dir, &clean_name);

        let configured = self.config.has_sync_config();
        self.last_status.configured = configured;
        self.last_status.enabled = self.config.sync_enabled;
        self.last_status.member_name = effective_name;
        if !configured {
            self.last_status.state = "unconfigured".to_string();
            self.last_status.message = "未配置上报参数".to_string();
        } else if !self.config.sync_enabled {
            self.last_status.state = "disabled".to_string();
            self.last_status.message = "已暂停本机自动上报".to_string();
        } else if self.last_status.state == "disabled" || self.last_status.state == "unconfigured" {
            self.last_status.state = "idle".to_string();
            self.last_status.message = "准备同步至家庭组".to_string();
        }

        // 重置冷却以便下次同步能用最新配置生效
        self.last_sync_attempt_ms = 0;
        Ok(self.public_config())
    }

    /// 第一阶段（持锁执行）：采集本地同口径数据与 CLI 配额，并判定是否需要发起上云请求。
    pub fn prepare_sync(
        &mut self,
        force_quota: bool,
        force_sync: bool,
    ) -> (Option<AntigravityQuotaStatus>, Option<SyncJob>, FamilySyncStatus) {
        let snap = self.collector.collect(force_quota);
        let cli_quota = quota_to_telemetry_status(&snap.quota);
        let fp = payload_fingerprint(&snap);
        let now = now_ms();
        let elapsed = now.saturating_sub(self.last_sync_attempt_ms);

        let configured = self.config.has_sync_config();
        let enabled = self.config.sync_enabled;
        self.last_status.configured = configured;
        self.last_status.enabled = enabled;
        self.last_status.member_name = self.config.member_name.clone();

        if !configured {
            self.last_status.state = "unconfigured".to_string();
            self.last_status.message = "未配置上报参数".to_string();
            return (cli_quota, None, self.last_status.clone());
        }
        if !enabled {
            self.last_status.state = "disabled".to_string();
            self.last_status.message = "已暂停本机自动上报".to_string();
            return (cli_quota, None, self.last_status.clone());
        }

        let need_sync = force_sync
            || self.last_sync_attempt_ms == 0
            || (fp != self.last_synced_sig && elapsed >= 30_000)
            || elapsed >= 5 * 60_000;

        if !need_sync {
            return (cli_quota, None, self.last_status.clone());
        }

        self.last_sync_attempt_ms = now;
        let job = SyncJob {
            config: self.config.clone(),
            device_id: self.device_id.clone(),
            hostname: self.hostname.clone(),
            username: self.username.clone(),
            member_name: self.config.member_name.clone(),
            snapshot: snap,
            fingerprint: fp,
        };
        (cli_quota, Some(job), self.last_status.clone())
    }

    /// 第三阶段（持锁回写）：将无锁 WinHTTP 同步结果写回本地状态。
    pub fn apply_sync_result(
        &mut self,
        fp: String,
        result: Result<String, String>,
    ) -> FamilySyncStatus {
        match result {
            Ok(alias) => {
                self.last_synced_sig = fp;
                self.last_status.state = "ok".to_string();
                self.last_status.last_sync_ts = now_ms();
                self.last_status.cloud_alias = alias;
                self.last_status.message = "已同步至家庭组".to_string();
            }
            Err(msg) => {
                self.last_status.state = "error".to_string();
                self.last_status.message = msg;
            }
        }
        self.last_status.clone()
    }
}

/// 第二阶段（无锁执行）：组装与家庭版一致的 JSON 并进行 HMAC-SHA256 签名上报。
pub fn execute_sync_job(job: &SyncJob) -> Result<String, String> {
    let base = job.config.cloud_url.trim().trim_end_matches('/');
    let raw_path = job.config.sync_path.trim();
    let norm_path = if raw_path.starts_with('/') {
        raw_path.to_string()
    } else {
        format!("/{raw_path}")
    };
    let endpoint = format!("{base}{norm_path}");

    let snap = &job.snapshot;
    let payload = json!({
        "device_id": job.device_id,
        "reported_name": job.member_name,
        "hostname": job.hostname,
        "username": job.username,
        "client_version": CLIENT_VERSION,
        "app_sources": snap.app_sources,
        "today": {
            "date": snap.today.date,
            "total_tokens": snap.today.total_tokens,
            "input_tokens": snap.today.input_tokens,
            "output_tokens": snap.today.output_tokens,
            "cached_tokens": snap.today.cached_tokens,
            "requests": snap.today.requests,
            "cost_usd": snap.today.cost_usd,
        },
        "d7": {
            "total_tokens": snap.d7.total_tokens,
            "cost_usd": snap.d7.cost_usd,
            "requests": snap.d7.requests,
        },
        "d30": {
            "total_tokens": snap.d30.total_tokens,
            "cost_usd": snap.d30.cost_usd,
            "requests": snap.d30.requests,
        },
        "h5": {
            "total_tokens": snap.h5.total_tokens,
            "cost_usd": snap.h5.cost_usd,
            "requests": snap.h5.requests,
            "gemini_usd": snap.pool_usage.h5.gemini_usd,
            "third_party_usd": snap.pool_usage.h5.third_party_usd,
        },
        "h24": {
            "total_tokens": snap.h24.total_tokens,
            "input_tokens": snap.h24.input_tokens,
            "output_tokens": snap.h24.output_tokens,
            "cached_tokens": snap.h24.cached_tokens,
            "requests": snap.h24.requests,
            "cost_usd": snap.h24.cost_usd,
            "gemini_usd": snap.pool_usage.h24.gemini_usd,
            "third_party_usd": snap.pool_usage.h24.third_party_usd,
        },
        "pool_usage": snap.pool_usage,
        "quota": snap.quota,
        "models": snap.models_7d.iter().take(12).collect::<Vec<_>>(),
        "daily": snap.daily_30d,
        "hourly_today": snap.hourly_today,
        "recent_timeline": snap.recent_timeline,
    });

    let body_str = serde_json::to_string(&payload).map_err(|_| "同步报文编码失败".to_string())?;
    let ts_ms = now_ms();
    let ts_str = ts_ms.to_string();
    let nonce = make_nonce(ts_ms);
    let sign_input = format!("{ts_str}.{nonce}.{body_str}");
    let sig_hex = hmac_sha256_hex(job.config.sign_secret.trim().as_bytes(), sign_input.as_bytes());

    let headers = [
        ("Content-Type", "application/json; charset=utf-8"),
        ("X-P-Ts", ts_str.as_str()),
        ("X-P-Nonce", nonce.as_str()),
        ("X-P-Sig", sig_hex.as_str()),
    ];

    match winhttp_request("POST", &endpoint, &headers, Some(&body_str)) {
        Ok((status_code, resp_text)) if (200..300).contains(&status_code) => {
            let alias = serde_json::from_str::<Value>(&resp_text)
                .ok()
                .and_then(|v| v.get("alias").and_then(Value::as_str).map(|s| s.to_string()))
                .unwrap_or_default();
            Ok(alias)
        }
        Ok((code, _)) => Err(format!("云端返回状态异常 ({code})")),
        Err(e) => Err(format!("网络连接失败，稍后自动重试 ({e})")),
    }
}

/// 将 CLI QuotaSnapshot 映射为「用量统计」底右卡可直接渲染的 AntigravityQuotaStatus。
pub fn quota_to_telemetry_status(quota: &QuotaSnapshot) -> Option<AntigravityQuotaStatus> {
    if !quota.cli_available || quota.groups.is_empty() {
        return None;
    }
    let now = now_ms();
    let mut mapped_groups = Vec::new();
    for g in &quota.groups {
        let g_label = if g.name.contains("Gemini") {
            "Gemini".to_string()
        } else if g.name.to_lowercase().contains("claude") || g.name.to_lowercase().contains("3p") {
            "Claude / GPT".to_string()
        } else if !g.name.trim().is_empty() {
            g.name.clone()
        } else {
            "模型组".to_string()
        };

        let mut windows = Vec::new();
        for b in &g.buckets {
            if b.disabled {
                continue;
            }
            let is_5h = b.window == "5h" || b.id.to_lowercase().contains("5h");
            let label = if is_5h {
                "5 小时额度".to_string()
            } else if b.window == "weekly" || b.id.to_lowercase().contains("weekly") {
                "每周额度".to_string()
            } else if !b.name.trim().is_empty() {
                b.name.clone()
            } else {
                b.window.clone()
            };
            windows.push(QuotaWindowItem {
                id: b.id.clone(),
                label,
                remaining_pct: (b.remaining_fraction * 100.0).clamp(0.0, 100.0),
                reset_time: b.reset_time.clone(),
                reset_label: format_reset_countdown(&b.reset_time, now),
                stale: false,
            });
        }
        if !windows.is_empty() {
            mapped_groups.push(QuotaGroupItem {
                key: g.name.to_lowercase(),
                display_name: g_label,
                windows,
            });
        }
    }
    if mapped_groups.is_empty() {
        return None;
    }

    Some(AntigravityQuotaStatus {
        available: true,
        gravitybox_running: false,
        tier: String::new(),
        app_version: String::new(),
        observed_at_ms: quota.fetched_at,
        source_note: "Antigravity CLI 实时直读".to_string(),
        groups: mapped_groups,
    })
}

// ==================== 4. 家庭组管理端 API（无锁执行） ====================

fn require_admin_config(cfg: &FamilyCloudConfig) -> Result<(String, String), String> {
    let base = cfg.cloud_url.trim().trim_end_matches('/').to_string();
    let pass = cfg.admin_pass.trim().to_string();
    if base.is_empty() || pass.is_empty() {
        return Err("AUTH_REQUIRED:请先配置云端地址与管理员口令".to_string());
    }
    Ok((base, pass))
}

fn extract_api_error(resp_text: &str, status: u32) -> String {
    serde_json::from_str::<Value>(resp_text)
        .ok()
        .and_then(|v| v.get("error").and_then(Value::as_str).map(|s| s.to_string()))
        .unwrap_or_else(|| format!("云端请求失败 ({status})"))
}

pub fn fetch_overview(cfg: &FamilyCloudConfig) -> Result<Value, String> {
    let (base, pass) = require_admin_config(cfg)?;
    let url = format!("{base}/api/overview");
    let headers = [("X-Admin-Pass", pass.as_str())];
    let (status, text) = winhttp_request("GET", &url, &headers, None)
        .map_err(|e| format!("无法连接家庭组云端：{e}"))?;
    if status == 401 {
        return Err("AUTH_REQUIRED:管理员口令不正确".to_string());
    }
    if !(200..300).contains(&status) {
        return Err(extract_api_error(&text, status));
    }
    serde_json::from_str::<Value>(&text).map_err(|e| format!("解析云端看板数据失败：{e}"))
}

pub fn rename_member(cfg: &FamilyCloudConfig, device_id: &str, alias: &str) -> Result<Value, String> {
    let (base, pass) = require_admin_config(cfg)?;
    let encoded = percent_encode_segment(device_id);
    let url = format!("{base}/api/member/{encoded}");
    let body = serde_json::to_string(&json!({ "alias": alias.trim() }))
        .map_err(|e| format!("编码参数失败：{e}"))?;
    let headers = [
        ("X-Admin-Pass", pass.as_str()),
        ("Content-Type", "application/json; charset=utf-8"),
    ];
    let (status, text) = winhttp_request("PATCH", &url, &headers, Some(&body))
        .map_err(|e| format!("无法连接家庭组云端：{e}"))?;
    if status == 401 {
        return Err("AUTH_REQUIRED:管理员口令不正确".to_string());
    }
    if !(200..300).contains(&status) {
        return Err(extract_api_error(&text, status));
    }
    serde_json::from_str::<Value>(&text).map_err(|e| format!("解析返回失败：{e}"))
}

pub fn delete_member(cfg: &FamilyCloudConfig, device_id: &str) -> Result<Value, String> {
    let (base, pass) = require_admin_config(cfg)?;
    let encoded = percent_encode_segment(device_id);
    let url = format!("{base}/api/member/{encoded}");
    let headers = [("X-Admin-Pass", pass.as_str())];
    let (status, text) = winhttp_request("DELETE", &url, &headers, None)
        .map_err(|e| format!("无法连接家庭组云端：{e}"))?;
    if status == 401 {
        return Err("AUTH_REQUIRED:管理员口令不正确".to_string());
    }
    if !(200..300).contains(&status) {
        return Err(extract_api_error(&text, status));
    }
    serde_json::from_str::<Value>(&text).map_err(|e| format!("解析返回失败：{e}"))
}

pub fn clear_member_alert(cfg: &FamilyCloudConfig, device_id: &str) -> Result<Value, String> {
    let (base, pass) = require_admin_config(cfg)?;
    let encoded = percent_encode_segment(device_id);
    let url = format!("{base}/api/member/{encoded}/clear-alert");
    let headers = [("X-Admin-Pass", pass.as_str())];
    let (status, text) = winhttp_request("POST", &url, &headers, None)
        .map_err(|e| format!("无法连接家庭组云端：{e}"))?;
    if status == 401 {
        return Err("AUTH_REQUIRED:管理员口令不正确".to_string());
    }
    if !(200..300).contains(&status) {
        return Err(extract_api_error(&text, status));
    }
    serde_json::from_str::<Value>(&text).map_err(|e| format!("解析返回失败：{e}"))
}

/// 家人邀请码：HP1.<base64url(JSON {u, p, s})>，家庭版客户端粘贴后即可接入同一家庭组
pub fn build_invite_code(cfg: &FamilyCloudConfig) -> Result<String, String> {
    let url = cfg.cloud_url.trim().trim_end_matches('/');
    if !url.starts_with("http") || cfg.sign_secret.trim().is_empty() {
        return Err("请先配置云端地址与同步密钥".to_string());
    }
    let json = serde_json::to_string(&json!({
        "u": url,
        "p": cfg.sync_path.trim(),
        "s": cfg.sign_secret.trim(),
    }))
    .map_err(|e| format!("生成邀请码失败：{e}"))?;
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let bytes = json.as_bytes();
    let mut out = String::from("HP1.");
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        let chars = chunk.len() + 1;
        for i in 0..chars {
            out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    Ok(out)
}

pub fn update_announcement(cfg: &FamilyCloudConfig, text: &str) -> Result<Value, String> {
    let (base, pass) = require_admin_config(cfg)?;
    let url = format!("{base}/api/announcement");
    let body = serde_json::to_string(&json!({ "text": text }))
        .map_err(|e| format!("编码参数失败：{e}"))?;
    let headers = [
        ("X-Admin-Pass", pass.as_str()),
        ("Content-Type", "application/json; charset=utf-8"),
    ];
    let (status, resp) = winhttp_request("POST", &url, &headers, Some(&body))
        .map_err(|e| format!("无法连接家庭组云端：{e}"))?;
    if status == 401 {
        return Err("AUTH_REQUIRED:管理员口令不正确".to_string());
    }
    if status == 404 {
        return Err("云端服务版本过旧，暂不支持公告".to_string());
    }
    if !(200..300).contains(&status) {
        return Err(extract_api_error(&resp, status));
    }
    serde_json::from_str::<Value>(&resp).map_err(|e| format!("解析返回失败：{e}"))
}

pub fn update_quota_basis(
    cfg: &FamilyCloudConfig,
    plan_label: &str,
    gemini_5h_usd: f64,
    gemini_weekly_usd: f64,
    third_party_5h_usd: f64,
    third_party_weekly_usd: f64,
) -> Result<Value, String> {
    let (base, pass) = require_admin_config(cfg)?;
    let url = format!("{base}/api/settings");
    let body = serde_json::to_string(&json!({
        "plan_label": plan_label.trim(),
        "gemini_5h_usd": gemini_5h_usd,
        "gemini_weekly_usd": gemini_weekly_usd,
        "third_party_5h_usd": third_party_5h_usd,
        "third_party_weekly_usd": third_party_weekly_usd,
    }))
    .map_err(|e| format!("编码参数失败：{e}"))?;
    let headers = [
        ("X-Admin-Pass", pass.as_str()),
        ("Content-Type", "application/json; charset=utf-8"),
    ];
    let (status, text) = winhttp_request("POST", &url, &headers, Some(&body))
        .map_err(|e| format!("无法连接家庭组云端：{e}"))?;
    if status == 401 {
        return Err("AUTH_REQUIRED:管理员口令不正确".to_string());
    }
    if !(200..300).contains(&status) {
        return Err(extract_api_error(&text, status));
    }
    serde_json::from_str::<Value>(&text).map_err(|e| format!("解析返回失败：{e}"))
}

// ==================== 5. 本地配置引导与设备标识复用 ====================

fn load_or_bootstrap_config(data_dir: &Path, config_path: &Path) -> FamilyCloudConfig {
    if let Ok(text) = fs::read_to_string(config_path) {
        if let Ok(cfg) = serde_json::from_str::<FamilyCloudConfig>(&text) {
            return cfg;
        }
    }

    // 首次运行自动探测同仓轻量家庭版的云端部署信息并迁移落盘（不在源码硬编码密钥）
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(root) = data_dir.parent().and_then(|p| p.parent()) {
        candidates.push(root.join("yuke-agy-pulse").join("cloud-deploy-info.local.json"));
    }
    candidates.push(PathBuf::from(
        r"D:\AI\APP\Yuke\yuke-agy-pulse\cloud-deploy-info.local.json",
    ));

    for path in candidates {
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let cleaned = text.trim_start_matches('\u{FEFF}');
        let Ok(info) = serde_json::from_str::<BootstrapDeployInfo>(cleaned) else {
            continue;
        };
        let url = info.cloud_url.trim().trim_end_matches('/').to_string();
        if url.is_empty() {
            continue;
        }
        let cfg = FamilyCloudConfig {
            cloud_url: url,
            admin_pass: info.admin_pass.trim().to_string(),
            sync_path: info.sync_path.trim().to_string(),
            sign_secret: info.sign_secret.trim().to_string(),
            sync_enabled: true,
            member_name: String::new(),
        };
        let _ = persist_config(config_path, &cfg);
        return cfg;
    }

    FamilyCloudConfig::default()
}

fn persist_config(path: &Path, cfg: &FamilyCloudConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建数据目录失败：{e}"))?;
    }
    let text = serde_json::to_string_pretty(cfg).map_err(|e| format!("序列化配置失败：{e}"))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text).map_err(|e| format!("写入临时配置失败：{e}"))?;
    if fs::rename(&tmp, path).is_err() {
        fs::copy(&tmp, path).map_err(|e| format!("更新配置失败：{e}"))?;
        let _ = fs::remove_file(&tmp);
    }
    Ok(())
}

pub fn detect_lite_client_path(data_dir: &Path) -> String {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(root) = data_dir.parent().and_then(|p| p.parent()) {
        candidates.push(root.join("yuke-agy-pulse").join("YukeAgyPulse.exe"));
    }
    candidates.push(PathBuf::from(r"D:\AI\APP\Yuke\yuke-agy-pulse\YukeAgyPulse.exe"));
    for p in candidates {
        if p.exists() {
            return p.to_string_lossy().to_string();
        }
    }
    String::new()
}

fn load_or_create_device_id(config_dir: &Path, hostname: &str, username: &str) -> String {
    let path = config_dir.join("device.json");
    if let Ok(text) = fs::read_to_string(&path) {
        if let Ok(f) = serde_json::from_str::<DeviceIdentityFile>(&text) {
            if f.device_id.len() >= 8 {
                return f.device_id;
            }
        }
    }
    let mut h1 = DefaultHasher::new();
    hostname.to_lowercase().hash(&mut h1);
    username.to_lowercase().hash(&mut h1);
    let base_hash = h1.finish();

    let mut h2 = DefaultHasher::new();
    now_ms().hash(&mut h2);
    std::process::id().hash(&mut h2);
    let salt = h2.finish();

    let device_id = format!("agy-{:08x}-{:06x}", base_hash as u32, (salt as u32) & 0xFFFFFF);
    let _ = fs::write(
        &path,
        serde_json::to_string_pretty(&DeviceIdentityFile {
            device_id: device_id.clone(),
        })
        .unwrap_or_default(),
    );
    device_id
}

fn load_member_name(config_dir: &Path, username: &str) -> String {
    let path = config_dir.join("prefs.json");
    if let Ok(text) = fs::read_to_string(&path) {
        if let Ok(p) = serde_json::from_str::<LocalMemberPrefs>(&text) {
            if !p.member_name.trim().is_empty() {
                return p.member_name.trim().to_string();
            }
        }
    }
    username.to_string()
}

fn save_member_prefs(config_dir: &Path, member_name: &str) {
    let _ = fs::create_dir_all(config_dir);
    let path = config_dir.join("prefs.json");
    if let Ok(text) = serde_json::to_string_pretty(&LocalMemberPrefs {
        member_name: member_name.to_string(),
    }) {
        let _ = fs::write(&path, text);
    }
}

fn make_nonce(ts_ms: i64) -> String {
    let seq = NONCE_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut h = DefaultHasher::new();
    ts_ms.hash(&mut h);
    seq.hash(&mut h);
    std::process::id().hash(&mut h);
    format!("{:016x}{:04x}", h.finish(), seq & 0xFFFF)
}

fn payload_fingerprint(snap: &LocalTelemetrySnapshot) -> String {
    let q_str: String = snap
        .quota
        .groups
        .iter()
        .flat_map(|g| g.buckets.iter())
        .map(|b| format!("{}:{:.2}:{}", b.id, b.remaining_fraction, b.disabled))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{}|{}|{}|{}|{}|{}|{}",
        snap.today.date,
        snap.today.total_tokens,
        snap.today.requests,
        snap.h5.total_tokens,
        snap.h24.total_tokens,
        snap.d7.total_tokens,
        q_str
    )
}

// ==================== 6. 通用原生 WinHTTP 客户端（8 MB 响应上限） ====================

#[derive(Debug, PartialEq, Eq)]
struct ParsedUrl {
    https: bool,
    host: String,
    port: u16,
    path_and_query: String,
}

fn parse_url(raw: &str) -> Result<ParsedUrl, String> {
    let trimmed = raw.trim();
    let (https, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r)
    } else {
        return Err("无效的 URL 协议".to_string());
    };

    let (authority, path_and_query) = match rest.find('/') {
        Some(idx) => (&rest[..idx], rest[idx..].to_string()),
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() {
        return Err("缺少主机名".to_string());
    }

    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p_str)) if !h.is_empty() && p_str.chars().all(|c| c.is_ascii_digit()) => {
            let p = p_str.parse::<u16>().map_err(|_| "端口号无效".to_string())?;
            (h.to_string(), p)
        }
        _ => (authority.to_string(), if https { 443 } else { 80 }),
    };

    Ok(ParsedUrl {
        https,
        host,
        port,
        path_and_query,
    })
}

pub fn percent_encode_segment(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn winhttp_request(
    method: &str,
    url: &str,
    extra_headers: &[(&str, &str)],
    body: Option<&str>,
) -> Result<(u32, String), String> {
    let parsed = parse_url(url)?;
    let is_local = parsed.host.eq_ignore_ascii_case("localhost") || parsed.host == "127.0.0.1";

    if is_local {
        winhttp_request_once(
            method,
            &parsed,
            extra_headers,
            body,
            WINHTTP_ACCESS_TYPE_NO_PROXY,
        )
    } else {
        match winhttp_request_once(
            method,
            &parsed,
            extra_headers,
            body,
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
        ) {
            Ok(res) => Ok(res),
            Err(first_err) => winhttp_request_once(
                method,
                &parsed,
                extra_headers,
                body,
                WINHTTP_ACCESS_TYPE_NO_PROXY,
            )
            .map_err(|_| first_err),
        }
    }
}

fn winhttp_request_once(
    method: &str,
    parsed: &ParsedUrl,
    extra_headers: &[(&str, &str)],
    body: Option<&str>,
    access_type: u32,
) -> Result<(u32, String), String> {
    let ua = to_wide("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36");
    let host_w = to_wide(&parsed.host);
    let verb_w = to_wide(method);
    let path_w = to_wide(&parsed.path_and_query);

    let mut header_buf = String::new();
    for (k, v) in extra_headers {
        header_buf.push_str(k);
        header_buf.push_str(": ");
        header_buf.push_str(v);
        header_buf.push_str("\r\n");
    }
    let has_headers = !header_buf.is_empty();
    let headers_w = if has_headers {
        to_wide(&header_buf)
    } else {
        Vec::new()
    };

    let body_bytes = body.unwrap_or("").as_bytes();
    let body_ptr = if body_bytes.is_empty() {
        std::ptr::null()
    } else {
        body_bytes.as_ptr() as *const c_void
    };
    let body_len = body_bytes.len() as u32;

    unsafe {
        let session = WinHttpOpen(
            ua.as_ptr(),
            access_type,
            std::ptr::null(),
            std::ptr::null(),
            0,
        );
        if session.is_null() {
            return Err("WinHttpOpen 失败".to_string());
        }

        let _ = WinHttpSetTimeouts(session, 10_000, 10_000, 10_000, 20_000);

        let connect = WinHttpConnect(session, host_w.as_ptr(), parsed.port, 0);
        if connect.is_null() {
            WinHttpCloseHandle(session);
            return Err("WinHttpConnect 失败".to_string());
        }

        let flags = if parsed.https { WINHTTP_FLAG_SECURE } else { 0 };
        let request = WinHttpOpenRequest(
            connect,
            verb_w.as_ptr(),
            path_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            flags,
        );
        if request.is_null() {
            WinHttpCloseHandle(connect);
            WinHttpCloseHandle(session);
            return Err("WinHttpOpenRequest 失败".to_string());
        }

        let hdr_ptr = if has_headers {
            headers_w.as_ptr()
        } else {
            std::ptr::null()
        };
        let hdr_len = if has_headers {
            (headers_w.len() - 1) as u32
        } else {
            0
        };

        let sent = WinHttpSendRequest(
            request, hdr_ptr, hdr_len, body_ptr, body_len, body_len, 0,
        );
        if sent == 0 {
            WinHttpCloseHandle(request);
            WinHttpCloseHandle(connect);
            WinHttpCloseHandle(session);
            return Err("WinHttpSendRequest 失败".to_string());
        }

        let recvd = WinHttpReceiveResponse(request, std::ptr::null_mut());
        if recvd == 0 {
            WinHttpCloseHandle(request);
            WinHttpCloseHandle(connect);
            WinHttpCloseHandle(session);
            return Err("WinHttpReceiveResponse 失败".to_string());
        }

        let mut status_code: u32 = 0;
        let mut status_size: u32 = std::mem::size_of::<u32>() as u32;
        let _ = WinHttpQueryHeaders(
            request,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            &mut status_code as *mut u32 as *mut c_void,
            &mut status_size,
            std::ptr::null_mut(),
        );

        let mut resp_buf: Vec<u8> = Vec::new();
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(request, &mut avail) == 0 || avail == 0 {
                break;
            }
            let remaining = MAX_HTTP_RESPONSE_BYTES.saturating_sub(resp_buf.len());
            if remaining == 0 {
                WinHttpCloseHandle(request);
                WinHttpCloseHandle(connect);
                WinHttpCloseHandle(session);
                return Err("云端响应超过 8 MB 上限".to_string());
            }
            let chunk_len = (avail as usize).min(65_536).min(remaining);
            let mut chunk = vec![0u8; chunk_len];
            let mut read: u32 = 0;
            if WinHttpReadData(
                request,
                chunk.as_mut_ptr() as *mut c_void,
                chunk_len as u32,
                &mut read,
            ) == 0
                || read == 0
            {
                break;
            }
            resp_buf.extend_from_slice(&chunk[..read as usize]);
        }

        WinHttpCloseHandle(request);
        WinHttpCloseHandle(connect);
        WinHttpCloseHandle(session);

        let text = String::from_utf8_lossy(&resp_buf).to_string();
        Ok((status_code, text))
    }
}

// ==================== 7. 与家庭版一致的 Antigravity 同口径采集器 ====================

struct AgyCollector {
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
}

impl AgyCollector {
    fn new(agy_config_dir: &Path) -> Self {
        let home_dir = std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("."));
        let appdata = std::env::var("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|_| home_dir.join("AppData").join("Roaming"));
        let archive_path = agy_config_dir.join("conv-archive-v1.json");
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
                        estimate_agy_cost_usd(&raw_model, input, output, cached, cw);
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

    fn collect(&mut self, force_quota: bool) -> LocalTelemetrySnapshot {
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

        self.refresh_gravitybox_supplement(mtime_cutoff_ms);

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
                    estimate_agy_cost_usd(&c.2, c.3, c.4, c.5, c.6);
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
            }
            if ev.ts_ms >= cutoff_5h_ms {
                add_period(&mut h5, ev);
                add_pool_bucket(&mut pool_usage.h5, ev);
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

        let quota = self.fetch_quota(force_quota, now);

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
            models_today: finalize_models(mod_today),
            models_7d: finalize_models(mod_7d),
            models_30d: finalize_models(mod_30d),
            daily_30d,
            hourly_today,
            recent_timeline,
            quota,
        }
    }

    fn detect_cli_path(&mut self) -> Option<PathBuf> {
        if let Some(p) = &self.cached_cli_path {
            if p.exists() {
                return Some(p.clone());
            }
        }
        if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
            let candidate = PathBuf::from(local_app).join("agy").join("bin").join("agy.exe");
            if candidate.exists() {
                self.cached_cli_path = Some(candidate.clone());
                return Some(candidate);
            }
        }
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
        // 默认 2 分钟缓存，减少频繁启动 agy CLI 进程
        if !force && self.last_quota_fetch_ms > 0 && now - self.last_quota_fetch_ms < 120_000 {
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

// ==================== 8. 与家庭版一致的 Antigravity 单价表 ====================

fn normalize_agy_model_id(raw: &str) -> String {
    let mut s = raw.trim().to_lowercase();
    if s.is_empty() {
        return "unknown".to_string();
    }
    if let Some(last) = s.rsplit('/').find(|seg| !seg.is_empty()) {
        s = last.to_string();
    }
    if s.contains("orchestrator-neon") {
        return "gemini-4-neon".to_string();
    }
    if s.contains("orchestrator-carbon") {
        return "gemini-4-carbon".to_string();
    }
    if s.contains("flash-worker") {
        return "gemini-4-hydrogen".to_string();
    }
    if let Some(idx) = s.rfind('-') {
        let tail = &s[idx + 1..];
        if (tail.len() == 4 || tail.len() == 8) && tail.chars().all(|c| c.is_ascii_digit()) {
            s.truncate(idx);
        }
    }
    loop {
        let mut trimmed = false;
        for suffix in [
            "-xhigh",
            "-high",
            "-medium",
            "-low",
            "-max",
            "-minimal",
            "-thinking",
            "-tiered",
            "-trial",
            "-preview",
        ] {
            if let Some(stripped) = s.strip_suffix(suffix) {
                s = stripped.to_string();
                trimmed = true;
                break;
            }
        }
        if !trimmed {
            break;
        }
    }
    s
}

fn estimate_agy_cost_usd(
    raw_model: &str,
    input_tokens: u64,
    output_tokens: u64,
    cached_tokens: u64,
    cache_write_tokens: u64,
) -> (String, String, f64) {
    let norm = normalize_agy_model_id(raw_model);
    let known: Option<(&str, f64, f64, f64, f64)> = match norm.as_str() {
        "gemini-4-neon" => Some(("Gemini 4 Neon", 3.0, 15.0, 0.15, 0.0)),
        "gemini-4-carbon" => Some(("Gemini 4 Carbon", 4.0, 20.0, 0.20, 0.0)),
        "gemini-4-hydrogen" => Some(("Gemini 4 Hydrogen", 1.5, 7.5, 0.075, 0.0)),
        "gemini-4-argon" => Some(("Gemini 4 Argon", 4.0, 20.0, 0.20, 0.0)),
        "gemini-3.9-flash" => Some(("Gemini 3.9 Flash", 0.8, 4.0, 0.08, 0.0)),
        "gemini-3.8-pro" => Some(("Gemini 3.8 Pro", 4.0, 18.0, 0.40, 0.0)),
        "gemini-3.8-flash" | "gemini-3.8-flash-n" => {
            Some(("Gemini 3.8 Flash", 0.75, 3.75, 0.075, 0.0))
        }
        "gemini-3.7-flash" | "gemini-3.6-flash" => Some(("Gemini 3 Flash", 0.75, 3.75, 0.075, 0.0)),
        "gemini-3.5-flash" => Some(("Gemini 3.5 Flash", 1.5, 9.0, 0.15, 0.0)),
        "gemini-3.5-flash-lite" => Some(("Gemini 3.5 Flash Lite", 0.30, 2.50, 0.03, 0.0)),
        "gemini-3.1-pro" => Some(("Gemini 3.1 Pro", 2.0, 12.0, 0.20, 0.0)),
        "gemini-2.5-pro" => Some(("Gemini 2.5 Pro", 1.25, 10.0, 0.125, 0.0)),
        "gemini-2.5-flash" => Some(("Gemini 2.5 Flash", 0.30, 2.50, 0.03, 0.0)),
        "claude-opus-5-5" | "claude-opus-5.5" => Some(("Claude Opus 5.5", 4.0, 20.0, 0.20, 5.0)),
        "claude-sonnet-5-5" | "claude-sonnet-5.5" => {
            Some(("Claude Sonnet 5.5", 2.0, 10.0, 0.10, 2.5))
        }
        "claude-opus-4-6" | "claude-opus-4.6" => Some(("Claude Opus 4.6", 5.0, 25.0, 0.50, 6.25)),
        "claude-sonnet-4-6" | "claude-sonnet-4.6" => {
            Some(("Claude Sonnet 4.6", 3.0, 15.0, 0.30, 3.75))
        }
        "claude-3-7-sonnet" | "claude-3-5-sonnet" => Some(("Claude Sonnet", 3.0, 15.0, 0.30, 3.75)),
        "claude-3-5-haiku" => Some(("Claude Haiku", 1.0, 5.0, 0.10, 1.25)),
        "gpt-oss-120b" => Some(("GPT-OSS 120B", 0.40, 1.60, 0.10, 0.0)),
        _ => None,
    };

    let (display_name, input, output, cached, cw) = if let Some(k) = known {
        (k.0.to_string(), k.1, k.2, k.3, k.4)
    } else {
        let rates = if norm.contains("claude") && norm.contains("opus") {
            (4.0, 20.0, 0.20, 5.0)
        } else if norm.contains("claude") && norm.contains("haiku") {
            (1.0, 5.0, 0.10, 1.25)
        } else if norm.contains("claude") {
            (2.5, 12.5, 0.20, 3.0)
        } else if norm.contains("gemini") && (norm.contains("flash") || norm.contains("lite")) {
            (0.75, 3.75, 0.075, 0.0)
        } else if norm.contains("gemini") && norm.contains("hydrogen") {
            (1.5, 7.5, 0.075, 0.0)
        } else if norm.contains("gemini") {
            (3.0, 15.0, 0.15, 0.0)
        } else {
            (2.0, 10.0, 0.15, 0.0)
        };
        (pretty_model_name(&norm), rates.0, rates.1, rates.2, rates.3)
    };

    let usd = (input_tokens as f64 * input
        + output_tokens as f64 * output
        + cached_tokens as f64 * cached
        + cache_write_tokens as f64 * cw)
        / 1_000_000.0;
    let safe = if usd.is_finite() && usd > 0.0 { usd } else { 0.0 };
    (norm, display_name, safe)
}

fn pretty_model_name(norm: &str) -> String {
    norm.split('-')
        .filter(|s| !s.is_empty())
        .map(|part| {
            let mut chs = part.chars();
            match chs.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chs.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// ==================== 9. 日志解析与时间工具 ====================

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
        if !line.starts_with('{') || !line.contains("PLANNER_RESPONSE") || !line.contains("_tokens")
        {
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
            estimate_agy_cost_usd(raw_model, input, output, cached, cw);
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

pub(crate) fn spawn_pipe_reader<R: Read + Send + 'static>(
    pipe: Option<R>,
) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    })
}

fn run_agy_usage_json(cli_path: &Path, timeout: Duration) -> Result<Vec<QuotaGroup>, String> {
    let mut child = Command::new(cli_path)
        .args(["usage", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("无法启动 agy CLI：{e}"))?;

    // 先开线程持续抽干 stdout / stderr，避免输出超过管道缓冲后子进程卡在写管道、最终误报超时
    let out_reader = spawn_pipe_reader(child.stdout.take());
    let err_reader = spawn_pipe_reader(child.stderr.take());

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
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
    };

    let stdout_bytes = out_reader.join().unwrap_or_default();
    let stderr_bytes = err_reader.join().unwrap_or_default();
    let stdout = String::from_utf8_lossy(&stdout_bytes).trim().to_string();
    let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_string();

    if !status.success() && stdout.is_empty() {
        let reason = if stderr.to_lowercase().contains("login")
            || stderr.to_lowercase().contains("auth")
        {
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

fn local_date_key(ts_ms: i64) -> String {
    Local
        .timestamp_millis_opt(ts_ms)
        .single()
        .unwrap_or_else(Local::now)
        .format("%Y-%m-%d")
        .to_string()
}

fn local_hour_index(ts_ms: i64) -> usize {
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

fn format_reset_countdown(reset_time: &str, now: i64) -> String {
    if reset_time.is_empty() {
        return String::new();
    }
    let Ok(dt) = DateTime::parse_from_rfc3339(reset_time) else {
        return String::new();
    };
    let diff_sec = (dt.timestamp_millis() - now) / 1000;
    if diff_sec <= 0 {
        return "即将重置".to_string();
    }
    let days = diff_sec / 86_400;
    let hours = (diff_sec % 86_400) / 3_600;
    let mins = (diff_sec % 3_600) / 60;
    if days > 0 {
        format!("{days}天 {hours}小时后重置")
    } else if hours > 0 {
        format!("{hours}小时 {mins}分后重置")
    } else if mins > 0 {
        format!("{mins}分后重置")
    } else {
        "即将重置".to_string()
    }
}

fn build_timeline_slots(mut events: Vec<&UsageEvent>, max_items: usize) -> Vec<TimelineSlot> {
    if events.is_empty() {
        return Vec::new();
    }
    events.sort_by_key(|e| e.ts_ms);
    let gap_ms: i64 = 15 * 60_000;
    let mut slots: Vec<TimelineSlot> = Vec::new();

    for ev in events {
        let merge_with_last = slots
            .last()
            .map(|last| {
                last.date == ev.date_key
                    && last.model == ev.model_key
                    && ev.ts_ms.saturating_sub(last.end_ts) <= gap_ms
                    && ev.ts_ms.saturating_sub(last.start_ts) <= 60 * 60_000
            })
            .unwrap_or(false);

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
    fn percent_encode_preserves_unreserved() {
        assert_eq!(percent_encode_segment("agy-09b39ec3_91b940.~"), "agy-09b39ec3_91b940.~");
        assert_eq!(percent_encode_segment("a/b c+d"), "a%2Fb%20c%2Bd");
    }

    #[test]
    fn parse_url_handles_defaults_and_ports() {
        assert_eq!(
            parse_url("https://pulse.example.com/api/overview").unwrap(),
            ParsedUrl {
                https: true,
                host: "pulse.example.com".to_string(),
                port: 443,
                path_and_query: "/api/overview".to_string(),
            }
        );
        assert_eq!(
            parse_url("http://127.0.0.1:8788").unwrap(),
            ParsedUrl {
                https: false,
                host: "127.0.0.1".to_string(),
                port: 8788,
                path_and_query: "/".to_string(),
            }
        );
    }

    #[test]
    fn normalize_model_aliases_match_lite_client() {
        assert_eq!(normalize_agy_model_id("google/orchestrator-neon-high"), "gemini-4-neon");
        assert_eq!(normalize_agy_model_id("gemini-3.8-flash-tiered-20261214"), "gemini-3.8-flash");
        assert_eq!(normalize_agy_model_id("flash-worker-low"), "gemini-4-hydrogen");
    }
}
