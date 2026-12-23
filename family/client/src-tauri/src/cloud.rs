// 密封云端同步模块：编译期字节混淆 + 动态 HMAC-SHA256 防篡改签名 + Windows 原生 WinHTTP 代理自适应

use crate::collector::{now_ms, LocalTelemetrySnapshot};
use crate::crypto::hmac_sha256_hex;
use crate::update::{is_newer, ClientUpdate, CLIENT_VERSION};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::hash_map::DefaultHasher;
use std::ffi::c_void;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_NO_PROXY,
    WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

include!(concat!(env!("OUT_DIR"), "/sealed_cfg.rs"));

static NONCE_SEQ: AtomicU64 = AtomicU64::new(1);

fn unseal(enc: &[u8], salt: u8) -> String {
    let bytes: Vec<u8> = enc
        .iter()
        .enumerate()
        .map(|(i, &b)| {
            let m = SEAL_MASK[i % SEAL_MASK.len()];
            let k = (i as u8).wrapping_mul(73).wrapping_add(salt);
            b ^ m ^ k
        })
        .collect();
    String::from_utf8(bytes).unwrap_or_default()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct LocalMemberPrefs {
    #[serde(default)]
    member_name: String,
}

/// 家庭组接入配置：密封版首次运行时落盘，或由邀请码写入；GitHub 通用版靠它继续同步
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CloudCfg {
    #[serde(default)]
    pub cloud_url: String,
    #[serde(default)]
    pub sync_path: String,
    #[serde(default)]
    pub sign_secret: String,
}

impl CloudCfg {
    pub fn is_ready(&self) -> bool {
        self.cloud_url.starts_with("http") && !self.sign_secret.is_empty()
    }
}

fn save_cloud_cfg(config_dir: &PathBuf, cfg: &CloudCfg) {
    let _ = fs::create_dir_all(config_dir);
    if let Ok(text) = serde_json::to_string_pretty(cfg) {
        let _ = fs::write(config_dir.join("cloud.json"), text);
    }
}

fn resolve_cloud_cfg(config_dir: &PathBuf) -> CloudCfg {
    let sealed = CloudCfg {
        cloud_url: unseal(SEALED_URL, 19).trim().trim_end_matches('/').to_string(),
        sync_path: unseal(SEALED_PATH, 47).trim().to_string(),
        sign_secret: unseal(SEALED_SECRET, 83).trim().to_string(),
    };
    if sealed.is_ready() {
        save_cloud_cfg(config_dir, &sealed);
        return sealed;
    }
    fs::read_to_string(config_dir.join("cloud.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<CloudCfg>(&t).ok())
        .filter(CloudCfg::is_ready)
        .unwrap_or_default()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DeviceIdentityFile {
    device_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncStatus {
    pub configured: bool,
    pub state: String, // "idle" | "ok" | "error" | "unconfigured"
    pub message: String,
    pub last_sync_ts: i64,
    pub device_id: String,
    pub member_name: String,
    pub hostname: String,
    pub username: String,
    pub cloud_alias: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuotaBasis {
    #[serde(default = "default_plan_label")]
    pub plan_label: String,
    #[serde(default = "default_g5h_usd")]
    pub gemini_5h_usd: f64,
    #[serde(default = "default_g_weekly_usd")]
    pub gemini_weekly_usd: f64,
    #[serde(default = "default_tp5h_usd")]
    pub third_party_5h_usd: f64,
    #[serde(default = "default_tp_weekly_usd")]
    pub third_party_weekly_usd: f64,
}

fn default_plan_label() -> String {
    "Ultra 20x".to_string()
}
fn default_g5h_usd() -> f64 {
    370.0
}
fn default_g_weekly_usd() -> f64 {
    1330.0
}
fn default_tp5h_usd() -> f64 {
    12.5
}
fn default_tp_weekly_usd() -> f64 {
    45.0
}

impl Default for QuotaBasis {
    fn default() -> Self {
        Self {
            plan_label: default_plan_label(),
            gemini_5h_usd: default_g5h_usd(),
            gemini_weekly_usd: default_g_weekly_usd(),
            third_party_5h_usd: default_tp5h_usd(),
            third_party_weekly_usd: default_tp_weekly_usd(),
        }
    }
}

impl QuotaBasis {
    pub fn sanitize(&mut self) {
        let lbl = self.plan_label.trim().chars().take(32).collect::<String>();
        self.plan_label = if lbl.is_empty() {
            default_plan_label()
        } else {
            lbl
        };
        if !self.gemini_weekly_usd.is_finite() || self.gemini_weekly_usd < 10.0 {
            self.gemini_weekly_usd = default_g_weekly_usd();
        }
        if !self.third_party_weekly_usd.is_finite() || self.third_party_weekly_usd < 1.0 {
            self.third_party_weekly_usd = default_tp_weekly_usd();
        }
        if !self.gemini_5h_usd.is_finite() || self.gemini_5h_usd < 5.0 {
            self.gemini_5h_usd = (self.gemini_weekly_usd / 3.6 * 10.0).round() / 10.0;
        }
        if !self.third_party_5h_usd.is_finite() || self.third_party_5h_usd < 0.5 {
            self.third_party_5h_usd = (self.third_party_weekly_usd / 3.6 * 10.0).round() / 10.0;
        }
    }
}

pub struct CloudManager {
    config_dir: PathBuf,
    device_id: String,
    hostname: String,
    username: String,
    member_name: String,
    quota_basis: QuotaBasis,
    cfg: CloudCfg,
    pub last_status: SyncStatus,
    /// 云端回执附带的家庭组脱敏汇总（离线时展示最近一次缓存）
    pub last_family: Option<Value>,
    /// 云端告知的最新客户端版本
    pub latest_update: Option<ClientUpdate>,
}

impl CloudManager {
    pub fn new() -> Self {
        let appdata = std::env::var("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("."));
        let config_dir = appdata.join("YukeAgyPulse");
        let _ = fs::create_dir_all(&config_dir);

        let hostname = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "Windows-PC".to_string());
        let username = std::env::var("USERNAME")
            .or_else(|_| std::env::var("USER"))
            .unwrap_or_else(|_| "user".to_string());

        let device_id = load_or_create_device_id(&config_dir, &hostname, &username);
        let member_name = load_member_name(&config_dir, &username);
        let quota_basis = load_quota_basis(&config_dir);
        let last_family = load_family_cache(&config_dir);
        let cfg = resolve_cloud_cfg(&config_dir);
        let configured = cfg.is_ready();

        let last_status = SyncStatus {
            configured,
            state: if configured { "idle" } else { "unconfigured" }.to_string(),
            message: if configured {
                "准备同步至家庭组".to_string()
            } else {
                "仅本地展示模式".to_string()
            },
            last_sync_ts: 0,
            device_id: device_id.clone(),
            member_name: member_name.clone(),
            hostname: hostname.clone(),
            username: username.clone(),
            cloud_alias: String::new(),
        };

        Self {
            config_dir,
            device_id,
            hostname,
            username,
            member_name,
            quota_basis,
            cfg,
            last_status,
            last_family,
            latest_update: None,
        }
    }

    pub fn cloud_url(&self) -> String {
        self.cfg.cloud_url.clone()
    }

    pub fn pending_update(&self) -> Option<ClientUpdate> {
        self.latest_update
            .clone()
            .filter(|u| is_newer(&u.version, CLIENT_VERSION))
    }

    pub fn join_with_invite(&mut self, code: &str) -> Result<SyncStatus, String> {
        let cfg = crate::update::parse_invite(code)?;
        save_cloud_cfg(&self.config_dir, &cfg);
        self.cfg = cfg;
        self.last_status.configured = true;
        self.last_status.state = "idle".to_string();
        self.last_status.message = "已接入家庭组，正在同步".to_string();
        Ok(self.last_status.clone())
    }

    pub fn quota_basis(&self) -> QuotaBasis {
        self.quota_basis.clone()
    }

    pub fn save_member_name(&mut self, name: String) -> Result<SyncStatus, String> {
        let trimmed = name.trim().chars().take(40).collect::<String>();
        let path = self.config_dir.join("prefs.json");
        let _ = fs::create_dir_all(&self.config_dir);
        let text = serde_json::to_string_pretty(&LocalMemberPrefs {
            member_name: trimmed.clone(),
        })
        .map_err(|e| format!("保存昵称失败：{e}"))?;
        fs::write(&path, text).map_err(|e| format!("写入昵称失败：{e}"))?;

        self.member_name = if trimmed.is_empty() {
            infer_name_from_exe().unwrap_or_else(|| self.username.clone())
        } else {
            trimmed
        };
        self.last_status.member_name = self.member_name.clone();
        Ok(self.last_status.clone())
    }

    pub fn sync_now(&mut self, snap: &LocalTelemetrySnapshot) -> SyncStatus {
        let base = self.cfg.cloud_url.clone();
        let path = self.cfg.sync_path.clone();
        let secret = self.cfg.sign_secret.clone();

        if base.is_empty() || secret.is_empty() {
            self.last_status.configured = false;
            self.last_status.state = "unconfigured".to_string();
            self.last_status.message = "仅本地展示模式".to_string();
            return self.last_status.clone();
        }

        let norm_path = if path.starts_with('/') {
            path
        } else {
            format!("/{path}")
        };
        let endpoint = format!("{}{}", base.trim_end_matches('/'), norm_path);

        let payload = json!({
            "device_id": self.device_id,
            "reported_name": self.member_name,
            "hostname": self.hostname,
            "username": self.username,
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

        let body_str = match serde_json::to_string(&payload) {
            Ok(s) => s,
            Err(_) => {
                self.last_status.state = "error".to_string();
                self.last_status.message = "同步报文编码失败".to_string();
                return self.last_status.clone();
            }
        };

        let ts_ms = now_ms();
        let nonce = make_nonce(ts_ms);
        let sign_input = format!("{ts_ms}.{nonce}.{body_str}");
        let sig_hex = hmac_sha256_hex(secret.as_bytes(), sign_input.as_bytes());

        match winhttp_post_signed(&endpoint, ts_ms, &nonce, &sig_hex, &body_str) {
            Ok((status_code, resp_text)) if (200..300).contains(&status_code) => {
                let parsed = serde_json::from_str::<Value>(&resp_text).ok();
                let alias = parsed
                    .as_ref()
                    .and_then(|v| v.get("alias").and_then(Value::as_str).map(|s| s.to_string()))
                    .unwrap_or_default();
                if let Some(qb_val) = parsed.as_ref().and_then(|v| v.get("quota_basis")) {
                    if let Ok(mut qb) = serde_json::from_value::<QuotaBasis>(qb_val.clone()) {
                        qb.sanitize();
                        save_quota_basis(&self.config_dir, &qb);
                        self.quota_basis = qb;
                    }
                }
                if let Some(fam) = parsed.as_ref().and_then(|v| v.get("family")) {
                    if fam.is_object() {
                        save_family_cache(&self.config_dir, fam);
                        self.last_family = Some(fam.clone());
                    }
                }
                self.latest_update = parsed
                    .as_ref()
                    .and_then(|v| v.get("client_update"))
                    .filter(|u| u.is_object())
                    .and_then(|u| serde_json::from_value::<ClientUpdate>(u.clone()).ok())
                    .filter(|u| !u.version.is_empty());
                self.last_status.configured = true;
                self.last_status.state = "ok".to_string();
                self.last_status.last_sync_ts = now_ms();
                self.last_status.cloud_alias = alias;
                self.last_status.message = "已同步至家庭组".to_string();
            }
            Ok(_) => {
                self.last_status.state = "error".to_string();
                self.last_status.message = "云端同步暂不可用".to_string();
            }
            Err(_) => {
                self.last_status.state = "error".to_string();
                self.last_status.message = "网络连接失败，稍后自动重试".to_string();
            }
        }

        self.last_status.clone()
    }
}

fn make_nonce(ts_ms: i64) -> String {
    let seq = NONCE_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut h = DefaultHasher::new();
    ts_ms.hash(&mut h);
    seq.hash(&mut h);
    std::process::id().hash(&mut h);
    format!("{:016x}{:04x}", h.finish(), (seq & 0xFFFF))
}

fn load_or_create_device_id(config_dir: &PathBuf, hostname: &str, username: &str) -> String {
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

fn infer_name_from_exe() -> Option<String> {
    let stem = std::env::current_exe()
        .ok()?
        .file_stem()?
        .to_str()?
        .trim()
        .to_string();
    for sep in ['-', '_', '·', ' '] {
        if let Some((_, right)) = stem.rsplit_once(sep) {
            let candidate = right.trim();
            if !candidate.is_empty()
                && !candidate.eq_ignore_ascii_case("pulse")
                && !candidate.eq_ignore_ascii_case("yukeagypulse")
                && !candidate.eq_ignore_ascii_case("family")
                && !candidate.eq_ignore_ascii_case("hearthpulse")
                && !candidate.eq_ignore_ascii_case("release")
                && !candidate.eq_ignore_ascii_case("test")
                && !candidate.eq_ignore_ascii_case("local")
            {
                return Some(candidate.chars().take(32).collect());
            }
        }
    }
    None
}

fn load_quota_basis(config_dir: &PathBuf) -> QuotaBasis {
    let path = config_dir.join("quota-basis.json");
    if let Ok(text) = fs::read_to_string(&path) {
        if let Ok(mut qb) = serde_json::from_str::<QuotaBasis>(&text) {
            qb.sanitize();
            return qb;
        }
    }
    QuotaBasis::default()
}

fn save_quota_basis(config_dir: &PathBuf, qb: &QuotaBasis) {
    let path = config_dir.join("quota-basis.json");
    let _ = fs::create_dir_all(config_dir);
    if let Ok(text) = serde_json::to_string_pretty(qb) {
        let _ = fs::write(&path, text);
    }
}

fn load_family_cache(config_dir: &PathBuf) -> Option<Value> {
    let text = fs::read_to_string(config_dir.join("family-cache.json")).ok()?;
    serde_json::from_str::<Value>(&text).ok().filter(Value::is_object)
}

fn save_family_cache(config_dir: &PathBuf, fam: &Value) {
    let _ = fs::create_dir_all(config_dir);
    if let Ok(text) = serde_json::to_string(fam) {
        let _ = fs::write(config_dir.join("family-cache.json"), text);
    }
}

fn load_member_name(config_dir: &PathBuf, username: &str) -> String {
    let path = config_dir.join("prefs.json");
    if let Ok(text) = fs::read_to_string(&path) {
        if let Ok(p) = serde_json::from_str::<LocalMemberPrefs>(&text) {
            if !p.member_name.trim().is_empty() {
                return p.member_name.trim().to_string();
            }
        }
    }
    infer_name_from_exe().unwrap_or_else(|| username.to_string())
}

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
        return Err("invalid scheme".to_string());
    };

    let (authority, path_and_query) = match rest.find('/') {
        Some(idx) => (&rest[..idx], rest[idx..].to_string()),
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() {
        return Err("missing host".to_string());
    }

    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p_str)) if p_str.chars().all(|c| c.is_ascii_digit()) => {
            let p = p_str.parse::<u16>().map_err(|_| "invalid port".to_string())?;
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

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn winhttp_post_signed(
    url: &str,
    ts_ms: i64,
    nonce: &str,
    sig_hex: &str,
    body: &str,
) -> Result<(u32, String), String> {
    let headers = format!(
        "Content-Type: application/json; charset=utf-8\r\nX-P-Ts: {ts_ms}\r\nX-P-Nonce: {nonce}\r\nX-P-Sig: {sig_hex}\r\n"
    );
    let (code, bytes) = http_request(url, "POST", &headers, body.as_bytes(), 512 * 1024)?;
    Ok((code, String::from_utf8_lossy(&bytes).to_string()))
}

/// 通用 WinHTTP 请求：先走系统代理，失败再直连；GET 会自动跟随重定向
pub fn http_request(
    url: &str,
    verb: &str,
    headers: &str,
    body: &[u8],
    max_bytes: usize,
) -> Result<(u32, Vec<u8>), String> {
    let parsed = parse_url(url)?;
    let is_local = parsed.host.eq_ignore_ascii_case("localhost") || parsed.host == "127.0.0.1";

    if is_local {
        winhttp_send_once(&parsed, verb, headers, body, WINHTTP_ACCESS_TYPE_NO_PROXY, max_bytes)
    } else {
        match winhttp_send_once(
            &parsed,
            verb,
            headers,
            body,
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            max_bytes,
        ) {
            Ok(res) => Ok(res),
            Err(first_err) => winhttp_send_once(
                &parsed,
                verb,
                headers,
                body,
                WINHTTP_ACCESS_TYPE_NO_PROXY,
                max_bytes,
            )
            .map_err(|_| first_err),
        }
    }
}

fn winhttp_send_once(
    parsed: &ParsedUrl,
    verb: &str,
    headers: &str,
    body_bytes: &[u8],
    access_type: u32,
    max_bytes: usize,
) -> Result<(u32, Vec<u8>), String> {
    let ua = to_wide("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36");
    let host_w = to_wide(&parsed.host);
    let verb_w = to_wide(verb);
    let path_w = to_wide(&parsed.path_and_query);
    let headers_w = to_wide(headers);

    unsafe {
        let session = WinHttpOpen(
            ua.as_ptr(),
            access_type,
            std::ptr::null(),
            std::ptr::null(),
            0,
        );
        if session.is_null() {
            return Err("open failed".to_string());
        }

        let _ = WinHttpSetTimeouts(session, 8000, 8000, 8000, 12000);

        let connect = WinHttpConnect(session, host_w.as_ptr(), parsed.port, 0);
        if connect.is_null() {
            WinHttpCloseHandle(session);
            return Err("connect failed".to_string());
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
            return Err("open request failed".to_string());
        }

        let hdr_len = if headers.is_empty() { 0 } else { (headers_w.len() - 1) as u32 };
        let hdr_ptr = if headers.is_empty() { std::ptr::null() } else { headers_w.as_ptr() };
        let sent = WinHttpSendRequest(
            request,
            hdr_ptr,
            hdr_len,
            body_bytes.as_ptr() as *const c_void,
            body_bytes.len() as u32,
            body_bytes.len() as u32,
            0,
        );
        if sent == 0 {
            WinHttpCloseHandle(request);
            WinHttpCloseHandle(connect);
            WinHttpCloseHandle(session);
            return Err("send failed".to_string());
        }

        let recvd = WinHttpReceiveResponse(request, std::ptr::null_mut());
        if recvd == 0 {
            WinHttpCloseHandle(request);
            WinHttpCloseHandle(connect);
            WinHttpCloseHandle(session);
            return Err("receive failed".to_string());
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
            let chunk_len = (avail as usize).min(16384);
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
            if resp_buf.len() >= max_bytes {
                break;
            }
        }

        WinHttpCloseHandle(request);
        WinHttpCloseHandle(connect);
        WinHttpCloseHandle(session);

        Ok((status_code, resp_buf))
    }
}
