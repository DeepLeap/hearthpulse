// 与可 | YUKE 算力脉搏 — DeepSeek Harness（DSH）与 WorkBuddy 插件额度/会话直读模块
// 严格遵循零凭据接触红线：仅读取账号池缓存与脱敏昵称，绝不读取、留存或输出任何 auth/token/cookie。

use crate::pricing::normalize_model_id;
use chrono::{Local, TimeZone};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const EXPIRING_SOON_WINDOW_MS: i64 = 7 * 86_400_000;
const STILL_ACTIVE_CODE: u32 = 259;

#[derive(Debug, Clone, Serialize)]
pub struct WorkBuddyPackageItem {
    pub package_name: String,
    pub remain: f64,
    pub size: f64,
    pub monthly: bool,
    pub expires_at_ms: Option<i64>,
    pub refresh_at_ms: Option<i64>,
    pub expiry_label: String,
    pub expiring_soon: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkBuddyAccountItem {
    pub account_id: String,
    pub display_name: String,
    pub is_active: bool,
    pub credits_total: f64,
    pub capacity_total: f64,
    pub expiring_soon: f64,
    pub nearest_expiry_ms: Option<i64>,
    pub nearest_expiry_label: String,
    pub observed_at_ms: i64,
    pub probe_outcome: String,
    pub live_overlaid: bool,
    pub packages: Vec<WorkBuddyPackageItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkBuddyRegionQuota {
    pub region: String, // "cn" | "global"
    pub label: String,  // "国内版" | "国际版"
    pub total_credits: f64,
    pub total_capacity: f64,
    pub remaining_pct: f64,
    pub account_count: usize,
    pub active_account_id: String,
    pub active_account_name: String,
    pub active_account_credits: f64,
    pub expiring_soon: f64,
    pub nearest_expiry_ms: Option<i64>,
    pub nearest_expiry_label: String,
    pub observed_at_ms: i64,
    pub live_overlaid: bool,
    pub live_error: String,
    pub accounts: Vec<WorkBuddyAccountItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WorkBuddyQuotaStatus {
    pub available: bool,
    pub plugin_installed: bool,
    pub plugin_version: String,
    pub host_running: bool,
    pub cli_available: bool,
    pub observed_at_ms: i64,
    pub live_refreshed_at_ms: i64,
    pub live_error: String,
    pub source_note: String,
    pub regions: Vec<WorkBuddyRegionQuota>,
}

#[derive(Debug, Clone)]
pub struct WorkBuddyCliRegionOverlay {
    pub region: String,
    pub signed_in: bool,
    pub account_id: String,
    pub display_name: String,
    pub credits: Option<f64>,
    pub error: String,
}

#[derive(Debug, Clone)]
pub struct WorkBuddyCliOverlay {
    pub fetched_at_ms: i64,
    pub plugin_version: String,
    pub host_running: bool,
    pub regions: HashMap<String, WorkBuddyCliRegionOverlay>,
}

#[derive(Debug, Clone)]
pub struct DshSessionEntry {
    pub stamp: String,
    pub session_id: String,
    pub mtime_ms: i64,
    pub ts_ms: i64,
    pub provider: String,
    pub model: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub cache_write_tokens: u64,
    pub total_tokens: u64,
    pub steps: u64,
    pub ttft_ms: Option<u64>,
    pub tps: Option<f64>,
    pub title: String,
    pub is_open: bool,
}

pub fn detect_dsh_home() -> PathBuf {
    if let Ok(raw) = std::env::var("DSH_HOME") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    home.join(".dsh")
}

pub fn detect_workbuddy_bin(dsh_home: &Path) -> Option<PathBuf> {
    let candidates = [
        dsh_home
            .join("plugins")
            .join("dsh-connect-workbuddy")
            .join("lib")
            .join("bin.js"),
        dsh_home
            .join("profiles")
            .join("desktop")
            .join("node_modules")
            .join("dsh-connect-workbuddy")
            .join("lib")
            .join("bin.js"),
        dsh_home
            .join("profiles")
            .join("acp")
            .join("node_modules")
            .join("dsh-connect-workbuddy")
            .join("lib")
            .join("bin.js"),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    unsafe {
        let handle = windows_sys::Win32::System::Threading::OpenProcess(
            windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        );
        if handle.is_null() {
            return false;
        }
        let mut exit_code: u32 = 0;
        let ok = windows_sys::Win32::System::Threading::GetExitCodeProcess(handle, &mut exit_code);
        windows_sys::Win32::Foundation::CloseHandle(handle);
        ok != 0 && exit_code == STILL_ACTIVE_CODE
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn round2(v: f64) -> f64 {
    if !v.is_finite() || v <= 0.0 {
        0.0
    } else {
        (v * 100.0).round() / 100.0
    }
}

fn norm_epoch_ms(raw: i64) -> i64 {
    if raw <= 0 {
        0
    } else if raw < 10_000_000_000 {
        raw.saturating_mul(1000)
    } else {
        raw
    }
}

fn val_f64_opt(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64).filter(|n| n.is_finite())
}

fn val_i64_opt(v: Option<&Value>) -> Option<i64> {
    v.and_then(Value::as_i64)
        .or_else(|| v.and_then(Value::as_f64).map(|f| f as i64))
        .filter(|&n| n > 0)
        .map(norm_epoch_ms)
}

fn val_u64(v: Option<&Value>) -> u64 {
    v.and_then(Value::as_u64)
        .or_else(|| v.and_then(Value::as_f64).map(|f| f.max(0.0) as u64))
        .unwrap_or(0)
}

fn format_expiry_countdown(target_ms: i64, monthly: bool, now: i64) -> String {
    if target_ms <= 0 {
        return if monthly {
            "月度自动刷新".to_string()
        } else {
            String::new()
        };
    }
    let diff_ms = target_ms - now;
    if monthly {
        if let Some(dt) = Local.timestamp_millis_opt(target_ms).single() {
            return format!("月包 · {}刷新", dt.format("%m-%d"));
        }
        return "月度自动刷新".to_string();
    }
    if diff_ms <= 0 {
        return "已过期".to_string();
    }
    let diff_sec = diff_ms / 1000;
    let days = diff_sec / 86_400;
    let hours = (diff_sec % 86_400) / 3_600;
    if days >= 30 {
        if let Some(dt) = Local.timestamp_millis_opt(target_ms).single() {
            return format!("{} 到期", dt.format("%m-%d"));
        }
        format!("{days}天后到期")
    } else if days >= 1 {
        format!("{days}天后到期")
    } else if hours >= 1 {
        format!("{hours}小时后到期")
    } else {
        "即将到期".to_string()
    }
}

fn format_hm(ts_ms: i64) -> String {
    if ts_ms <= 0 {
        return String::new();
    }
    Local
        .timestamp_millis_opt(ts_ms)
        .single()
        .map(|dt| dt.format("%H:%M").to_string())
        .unwrap_or_default()
}

fn format_md_hm(ts_ms: i64) -> String {
    if ts_ms <= 0 {
        return String::new();
    }
    Local
        .timestamp_millis_opt(ts_ms)
        .single()
        .map(|dt| dt.format("%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

fn short_id_fallback(account_id: &str) -> String {
    let trimmed = account_id.trim();
    if trimmed.is_empty() {
        return "未命名账号".to_string();
    }
    let prefix: String = trimmed.chars().take(8).collect();
    format!("账号 {prefix}")
}

/// 仅从 workbuddy-vault/{region}/*.json 提取 accountId 与 account.nickname（绝不触碰 auth 凭据）
fn load_vault_nicknames(dsh_home: &Path, region: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let dir = dsh_home.join("workbuddy-vault").join(region);
    let Ok(entries) = fs::read_dir(&dir) else {
        return map;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Ok(text) = fs::read_to_string(&p) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let aid = val
            .get("accountId")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                p.file_stem()
                    .and_then(|s| s.to_str())
                    .map(|s| s.trim().to_string())
            })
            .unwrap_or_default();
        if aid.is_empty() {
            continue;
        }
        let nick = val
            .get("account")
            .and_then(|a| a.get("nickname"))
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if let Some(n) = nick {
            map.insert(aid, n);
        }
    }
    map
}

fn read_plugin_version_fallback(dsh_home: &Path) -> String {
    let pkg_paths = [
        dsh_home
            .join("plugins")
            .join("dsh-connect-workbuddy")
            .join("package.json"),
        dsh_home
            .join("profiles")
            .join("desktop")
            .join("node_modules")
            .join("dsh-connect-workbuddy")
            .join("package.json"),
    ];
    for p in pkg_paths {
        if let Ok(text) = fs::read_to_string(&p) {
            if let Ok(val) = serde_json::from_str::<Value>(&text) {
                if let Some(v) = val.get("version").and_then(Value::as_str) {
                    if !v.trim().is_empty() {
                        return v.trim().to_string();
                    }
                }
            }
        }
    }
    String::new()
}

/// 纯本地只读 WorkBuddy 国内外账号池额度，并按时间戳安全合并可选的内存 CLI 实时覆盖层
pub fn read_workbuddy_quota(
    dsh_home: &Path,
    overlay: Option<&WorkBuddyCliOverlay>,
) -> WorkBuddyQuotaStatus {
    read_workbuddy_quota_at(dsh_home, overlay, now_ms())
}

fn read_workbuddy_quota_at(
    dsh_home: &Path,
    overlay: Option<&WorkBuddyCliOverlay>,
    now: i64,
) -> WorkBuddyQuotaStatus {
    let cli_bin = detect_workbuddy_bin(dsh_home);
    let cli_available = cli_bin.is_some();

    let mut plugin_version = String::new();
    let mut host_running = false;
    let hb_path = dsh_home.join(".workbuddy-host-heartbeat.json");
    if let Ok(text) = fs::read_to_string(&hb_path) {
        if let Ok(val) = serde_json::from_str::<Value>(&text) {
            if let Some(v) = val.get("pluginVersion").and_then(Value::as_str) {
                plugin_version = v.trim().to_string();
            }
            let pid = val.get("pid").and_then(Value::as_u64).unwrap_or(0) as u32;
            if pid > 0 {
                host_running = is_pid_alive(pid);
            }
        }
    }
    if plugin_version.is_empty() {
        plugin_version = read_plugin_version_fallback(dsh_home);
    }
    if let Some(ov) = overlay {
        if plugin_version.is_empty() && !ov.plugin_version.is_empty() {
            plugin_version = ov.plugin_version.clone();
        }
        if ov.host_running {
            host_running = true;
        }
    }

    let mut regions = Vec::new();
    let mut latest_observed = 0i64;
    let mut any_live_overlaid = false;
    let mut live_errors: Vec<String> = Vec::new();

    for (region_key, region_label) in [("cn", "国内版"), ("global", "国际版")] {
        let nicknames = load_vault_nicknames(dsh_home, region_key);
        let pool_path = dsh_home.join(format!(".workbuddy-pool.{region_key}.json"));
        let pool_val = fs::read_to_string(&pool_path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok());

        let mut rotation_id = String::new();
        let mut probe_map: HashMap<String, String> = HashMap::new();
        let mut accounts_map: HashMap<String, WorkBuddyAccountItem> = HashMap::new();

        if let Some(val) = pool_val.as_ref() {
            if let Some(rot_id) = val
                .get("rotation")
                .and_then(|r| r.get("accountId"))
                .and_then(Value::as_str)
            {
                rotation_id = rot_id.trim().to_string();
            }
            if let Some(probes) = val.get("probes").and_then(Value::as_object) {
                for (aid, pval) in probes {
                    if let Some(outcome) = pval.get("outcome").and_then(Value::as_str) {
                        probe_map.insert(aid.clone(), outcome.trim().to_string());
                    }
                }
            }
            if let Some(credits_obj) = val.get("credits").and_then(Value::as_object) {
                for (aid, entry) in credits_obj {
                    let at_ms = val_i64_opt(entry.get("atMs")).unwrap_or(0);
                    let Some(cobj) = entry.get("credits") else {
                        continue;
                    };
                    let total = round2(val_f64_opt(cobj.get("total")).unwrap_or(0.0));
                    let json_expiring =
                        round2(val_f64_opt(cobj.get("expiringSoon")).unwrap_or(0.0));
                    let json_nearest = val_i64_opt(cobj.get("nearestExpiryMs"));

                    let mut packages = Vec::new();
                    let mut cap_total = 0.0f64;
                    let mut calc_expiring = 0.0f64;
                    let mut earliest_future_exp: Option<i64> = None;
                    let mut has_monthly = false;
                    let mut earliest_refresh: Option<i64> = None;

                    if let Some(pkgs) = cobj.get("packages").and_then(Value::as_array) {
                        for pkg in pkgs {
                            let pname = pkg
                                .get("packageName")
                                .and_then(Value::as_str)
                                .unwrap_or("积分包")
                                .trim()
                                .to_string();
                            let remain = round2(val_f64_opt(pkg.get("remain")).unwrap_or(0.0));
                            let size = round2(val_f64_opt(pkg.get("size")).unwrap_or(0.0));
                            let monthly =
                                pkg.get("monthly").and_then(Value::as_bool).unwrap_or(false);
                            let expires_at_ms = val_i64_opt(pkg.get("expiresAtMs"));
                            let refresh_at_ms = val_i64_opt(pkg.get("refreshAtMs"));

                            cap_total += size.max(remain);
                            let mut pkg_soon = false;
                            if monthly {
                                has_monthly = true;
                                if let Some(rms) = refresh_at_ms {
                                    earliest_refresh = Some(match earliest_refresh {
                                        Some(cur) => cur.min(rms),
                                        None => rms,
                                    });
                                }
                            } else if remain > 0.0 {
                                if let Some(ems) = expires_at_ms {
                                    let delta = ems - now;
                                    if delta > 0 && delta <= EXPIRING_SOON_WINDOW_MS {
                                        calc_expiring += remain;
                                        pkg_soon = true;
                                    }
                                    if delta > 0 {
                                        earliest_future_exp = Some(match earliest_future_exp {
                                            Some(cur) => cur.min(ems),
                                            None => ems,
                                        });
                                    }
                                }
                            }

                            let target_ms = if monthly {
                                refresh_at_ms.or(expires_at_ms).unwrap_or(0)
                            } else {
                                expires_at_ms.unwrap_or(0)
                            };
                            let expiry_label = format_expiry_countdown(target_ms, monthly, now);
                            packages.push(WorkBuddyPackageItem {
                                package_name: pname,
                                remain,
                                size,
                                monthly,
                                expires_at_ms,
                                refresh_at_ms,
                                expiry_label,
                                expiring_soon: pkg_soon,
                            });
                        }
                    }

                    // 按到期时间优先排序（即将到期的非月包排前面，方便核查）
                    packages.sort_by(|a, b| {
                        a.monthly.cmp(&b.monthly).then_with(|| {
                            a.expires_at_ms
                                .unwrap_or(i64::MAX)
                                .cmp(&b.expires_at_ms.unwrap_or(i64::MAX))
                        })
                    });

                    let nearest_expiry_ms = earliest_future_exp.or(json_nearest);
                    let nearest_expiry_label = if let Some(ms) = nearest_expiry_ms {
                        format_expiry_countdown(ms, false, now)
                    } else if has_monthly {
                        format_expiry_countdown(earliest_refresh.unwrap_or(0), true, now)
                    } else {
                        String::new()
                    };

                    let display_name = nicknames
                        .get(aid)
                        .cloned()
                        .unwrap_or_else(|| short_id_fallback(aid));
                    let probe_outcome = probe_map.get(aid).cloned().unwrap_or_default();

                    accounts_map.insert(
                        aid.clone(),
                        WorkBuddyAccountItem {
                            account_id: aid.clone(),
                            display_name,
                            is_active: !rotation_id.is_empty() && rotation_id == *aid,
                            credits_total: total,
                            capacity_total: round2(cap_total.max(total)),
                            expiring_soon: round2(json_expiring.max(calc_expiring)),
                            nearest_expiry_ms,
                            nearest_expiry_label,
                            observed_at_ms: at_ms,
                            probe_outcome,
                            live_overlaid: false,
                            packages,
                        },
                    );
                }
            }
        }

        // 合并可选的内存 CLI 实时覆盖层（仅覆盖更新时间更新的活跃账号，绝不丢弃本地池明细）
        let mut region_live_overlaid = false;
        let mut region_live_error = String::new();
        if let Some(ov) = overlay {
            if let Some(rov) = ov.regions.get(region_key) {
                if !rov.error.is_empty() {
                    region_live_error = rov.error.clone();
                    live_errors.push(format!("{region_label}：{}", rov.error));
                }
                if rov.signed_in {
                    if let Some(live_credits) = rov.credits {
                        let live_val = round2(live_credits);
                        let target_id = if !rov.account_id.is_empty() {
                            rov.account_id.clone()
                        } else if !rotation_id.is_empty() {
                            rotation_id.clone()
                        } else {
                            format!("cli-{region_key}")
                        };

                        if let Some(acc) = accounts_map.get_mut(&target_id) {
                            if ov.fetched_at_ms >= acc.observed_at_ms {
                                acc.credits_total = live_val;
                                acc.capacity_total = round2(acc.capacity_total.max(live_val));
                                acc.observed_at_ms = ov.fetched_at_ms;
                                acc.live_overlaid = true;
                                if rotation_id.is_empty() {
                                    acc.is_active = true;
                                }
                                if acc.display_name.starts_with("账号 ")
                                    && !rov.display_name.is_empty()
                                {
                                    acc.display_name = rov.display_name.clone();
                                }
                                region_live_overlaid = true;
                            }
                        } else {
                            let dname = nicknames
                                .get(&target_id)
                                .cloned()
                                .or_else(|| {
                                    if !rov.display_name.is_empty() {
                                        Some(rov.display_name.clone())
                                    } else {
                                        None
                                    }
                                })
                                .unwrap_or_else(|| short_id_fallback(&target_id));
                            accounts_map.insert(
                                target_id.clone(),
                                WorkBuddyAccountItem {
                                    account_id: target_id.clone(),
                                    display_name: dname,
                                    is_active: true,
                                    credits_total: live_val,
                                    capacity_total: live_val,
                                    expiring_soon: 0.0,
                                    nearest_expiry_ms: None,
                                    nearest_expiry_label: String::new(),
                                    observed_at_ms: ov.fetched_at_ms,
                                    probe_outcome: "ok".to_string(),
                                    live_overlaid: true,
                                    packages: Vec::new(),
                                },
                            );
                            region_live_overlaid = true;
                        }
                    }
                }
            }
        }

        if accounts_map.is_empty() {
            continue;
        }

        let mut accounts: Vec<WorkBuddyAccountItem> = accounts_map.into_values().collect();
        accounts.sort_by(|a, b| {
            b.is_active
                .cmp(&a.is_active)
                .then_with(|| {
                    b.credits_total
                        .partial_cmp(&a.credits_total)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| a.display_name.cmp(&b.display_name))
        });
        if !accounts.iter().any(|a| a.is_active) {
            if let Some(first) = accounts.first_mut() {
                first.is_active = true;
            }
        }

        let total_credits = round2(accounts.iter().map(|a| a.credits_total).sum());
        let total_capacity = round2(accounts.iter().map(|a| a.capacity_total).sum());
        let remaining_pct = if total_capacity > 0.0 {
            ((total_credits / total_capacity) * 100.0).clamp(0.0, 100.0)
        } else if total_credits > 0.0 {
            100.0
        } else {
            0.0
        };
        let expiring_soon = round2(accounts.iter().map(|a| a.expiring_soon).sum());
        let nearest_expiry_ms = accounts
            .iter()
            .filter_map(|a| a.nearest_expiry_ms)
            .filter(|&ms| ms > now)
            .min()
            .or_else(|| accounts.iter().filter_map(|a| a.nearest_expiry_ms).min());
        let nearest_expiry_label = if let Some(ms) = nearest_expiry_ms {
            format_expiry_countdown(ms, false, now)
        } else {
            accounts
                .iter()
                .find_map(|a| {
                    if !a.nearest_expiry_label.is_empty() {
                        Some(a.nearest_expiry_label.clone())
                    } else {
                        None
                    }
                })
                .unwrap_or_default()
        };
        let region_obs = accounts
            .iter()
            .map(|a| a.observed_at_ms)
            .max()
            .unwrap_or(0);
        if region_obs > latest_observed {
            latest_observed = region_obs;
        }
        if region_live_overlaid {
            any_live_overlaid = true;
        }

        let active_acc = accounts
            .iter()
            .find(|a| a.is_active)
            .or_else(|| accounts.first());
        let active_account_id = active_acc.map(|a| a.account_id.clone()).unwrap_or_default();
        let active_account_name = active_acc
            .map(|a| a.display_name.clone())
            .unwrap_or_default();
        let active_account_credits = active_acc.map(|a| a.credits_total).unwrap_or(0.0);

        regions.push(WorkBuddyRegionQuota {
            region: region_key.to_string(),
            label: region_label.to_string(),
            total_credits,
            total_capacity,
            remaining_pct: (remaining_pct * 10.0).round() / 10.0,
            account_count: accounts.len(),
            active_account_id,
            active_account_name,
            active_account_credits,
            expiring_soon,
            nearest_expiry_ms,
            nearest_expiry_label,
            observed_at_ms: region_obs,
            live_overlaid: region_live_overlaid,
            live_error: region_live_error,
            accounts,
        });
    }

    let available = !regions.is_empty();
    let plugin_installed =
        cli_available || available || !plugin_version.is_empty() || hb_path.exists();
    let live_refreshed_at_ms = overlay.map(|o| o.fetched_at_ms).unwrap_or(0);
    let live_error = live_errors.join("；");

    let source_note = if available {
        if any_live_overlaid && live_refreshed_at_ms > 0 {
            format!("CLI 实时校准 · {}", format_hm(live_refreshed_at_ms))
        } else {
            let t_label = format_md_hm(latest_observed);
            match (host_running, t_label.is_empty()) {
                (true, false) => format!("本地账号池缓存 · DSH 在线（{t_label}）"),
                (true, true) => "本地账号池缓存 · DSH 在线".to_string(),
                (false, false) => format!("本地账号池缓存（{t_label} · DSH 未运行）"),
                (false, true) => "本地账号池缓存（DSH 未运行）".to_string(),
            }
        }
    } else if plugin_installed {
        "已安装 WorkBuddy 插件，等待账号池写入缓存或点击实时刷新".to_string()
    } else {
        "未检测到 DeepSeek Harness WorkBuddy 插件数据".to_string()
    };

    WorkBuddyQuotaStatus {
        available,
        plugin_installed,
        plugin_version,
        host_running,
        cli_available,
        observed_at_ms: latest_observed,
        live_refreshed_at_ms,
        live_error,
        source_note,
        regions,
    }
}

/// 仅在用户主动点击刷新按钮时调用插件 CLI（`node bin.js status --json`）实时校准活跃账号余额
pub fn refresh_workbuddy_quota_via_cli(dsh_home: &Path) -> Result<WorkBuddyCliOverlay, String> {
    let bin_path = detect_workbuddy_bin(dsh_home)
        .ok_or_else(|| "未检测到 dsh-connect-workbuddy 插件".to_string())?;

    let mut child = Command::new("node")
        .arg(&bin_path)
        .args(["status", "--json"])
        .env("DSH_HOME", dsh_home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("启动 Node 执行 WorkBuddy CLI 失败：{e}"))?;

    // 持续抽干管道，避免 JSON 输出较大时子进程阻塞在写管道上
    let out_reader = crate::family::spawn_pipe_reader(child.stdout.take());
    let err_reader = crate::family::spawn_pipe_reader(child.stderr.take());

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("WorkBuddy 实时查询超时（15s）".to_string());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                let _ = child.kill();
                return Err(format!("等待 WorkBuddy CLI 结束失败：{e}"));
            }
        }
    }

    let stdout_bytes = out_reader.join().unwrap_or_default();
    let stderr_bytes = err_reader.join().unwrap_or_default();
    let stdout = String::from_utf8_lossy(&stdout_bytes).trim().to_string();
    let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_string();

    if stdout.is_empty() {
        let msg = if !stderr.is_empty() {
            stderr.chars().take(120).collect::<String>()
        } else {
            "WorkBuddy CLI 未返回输出".to_string()
        };
        return Err(msg);
    }

    let root: Value = serde_json::from_str(&stdout)
        .map_err(|_| "WorkBuddy CLI 返回格式异常，无法解析 JSON".to_string())?;

    let plugin_version = root
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let host_running = root
        .get("hostBundle")
        .and_then(Value::as_str)
        .map(|s| s.eq_ignore_ascii_case("running"))
        .unwrap_or(false);

    let mut regions = HashMap::new();
    if let Some(reg_obj) = root.get("regions").and_then(Value::as_object) {
        for (rkey, rval) in reg_obj {
            let signed_in = rval
                .get("status")
                .and_then(Value::as_str)
                .map(|s| s.eq_ignore_ascii_case("signed-in"))
                .unwrap_or(false);
            let account_id = rval
                .get("accountId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let display_name = rval
                .get("nickname")
                .or_else(|| rval.get("accountName"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let error = rval
                .get("creditsError")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let credits = if error.is_empty() {
                val_f64_opt(rval.get("credits")).map(round2)
            } else {
                None
            };
            regions.insert(
                rkey.clone(),
                WorkBuddyCliRegionOverlay {
                    region: rkey.clone(),
                    signed_in,
                    account_id,
                    display_name,
                    credits,
                    error,
                },
            );
        }
    }

    Ok(WorkBuddyCliOverlay {
        fetched_at_ms: now_ms(),
        plugin_version,
        host_running,
        regions,
    })
}

/// 解析 DeepSeek Harness 单份会话缓存（~/.dsh/storages/session_projcache/sessions/*.json）
pub fn parse_dsh_projcache(fp: &Path, stamp: String, mtime_ms: i64) -> Option<DshSessionEntry> {
    let fname = fp.file_name().and_then(|s| s.to_str())?;
    if fname.starts_with('.') {
        return None;
    }
    let session_id = fp.file_stem().and_then(|s| s.to_str())?.trim().to_string();
    if session_id.is_empty() {
        return None;
    }

    let text = fs::read_to_string(fp).ok()?;
    let root: Value = serde_json::from_str(&text).ok()?;
    let record = root.get("record")?;
    let rows = record.get("rows")?;

    let totals = rows
        .get("tokenUsage")
        .and_then(|v| v.get("val"))
        .and_then(|v| v.get("totals"))?;

    let input_tokens = val_u64(totals.get("uncachedInputTokens"));
    let output_tokens = val_u64(totals.get("outputTokens"));
    let cached_tokens = val_u64(totals.get("cacheReadTokens"));
    let cache_write_tokens = val_u64(totals.get("cacheWriteTokens"));
    let total_tokens = input_tokens + output_tokens + cached_tokens + cache_write_tokens;
    if total_tokens == 0 {
        return None;
    }

    // 优先使用 lastPromptAt，其次 createdAt，最后回退 mtime_ms（防止 DSH 启动重存旧会话被误计入今日）
    let last_prompt_at = val_i64_opt(
        rows.get("sessionListMetadata")
            .and_then(|v| v.get("val"))
            .and_then(|v| v.get("lastPromptAt")),
    );
    let created_at = val_i64_opt(record.get("identity").and_then(|v| v.get("createdAt")));
    let ts_ms = last_prompt_at
        .or(created_at)
        .unwrap_or_else(|| norm_epoch_ms(mtime_ms));

    let last_used = rows
        .get("modelSelection")
        .and_then(|v| v.get("val"))
        .and_then(|v| v.get("lastUsed"));
    let provider = last_used
        .and_then(|v| v.get("provider"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let raw_model = last_used
        .and_then(|v| v.get("model"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("deepseek-v4.1-flash");
    let model = normalize_model_id(raw_model);

    let stats = rows.get("sessionStats").and_then(|v| v.get("val"));
    let steps_raw = val_u64(stats.and_then(|s| s.get("steps")));
    let turns_raw = val_u64(stats.and_then(|s| s.get("turns")));
    let steps = steps_raw.max(turns_raw).max(1);

    let ttft_total = val_u64(stats.and_then(|s| s.get("ttftMs")));
    let ttft_steps = val_u64(stats.and_then(|s| s.get("ttftSteps")));
    let ttft_ms = if ttft_total > 0 && ttft_steps > 0 {
        Some((ttft_total / ttft_steps).min(600_000))
    } else {
        None
    };

    let decode_ms = val_u64(stats.and_then(|s| s.get("decodeMs")));
    let decode_tokens = val_u64(stats.and_then(|s| s.get("decodeTokens")));
    let tps = if decode_ms >= 200 && decode_tokens > 0 {
        let rate = decode_tokens as f64 / (decode_ms as f64 / 1000.0);
        if rate.is_finite() && rate > 0.0 {
            Some(((rate.min(2000.0)) * 10.0).round() / 10.0)
        } else {
            None
        }
    } else {
        None
    };

    let title = rows
        .get("title")
        .and_then(|v| v.get("val"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            rows.get("workingDirectory")
                .and_then(|v| v.get("val"))
                .and_then(Value::as_str)
                .or_else(|| {
                    record
                        .get("identity")
                        .and_then(|v| v.get("cwd"))
                        .and_then(Value::as_str)
                })
                .and_then(|c| Path::new(c).file_name().and_then(|n| n.to_str()))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        })
        .unwrap_or_else(|| "DeepSeek Harness 会话".to_string());

    let open_turn = rows
        .get("turnBoundary")
        .and_then(|v| v.get("val"))
        .and_then(|v| v.get("openTurnStartSeq"))
        .map(|v| !v.is_null())
        .unwrap_or(false);
    let open_step = stats
        .and_then(|s| s.get("openStep"))
        .map(|v| !v.is_null())
        .unwrap_or(false);

    Some(DshSessionEntry {
        stamp,
        session_id,
        mtime_ms,
        ts_ms,
        provider,
        model,
        input_tokens,
        output_tokens,
        cached_tokens,
        cache_write_tokens,
        total_tokens,
        steps,
        ttft_ms,
        tps,
        title,
        is_open: open_turn || open_step,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;

    fn make_temp_dir(label: &str) -> PathBuf {
        let ts = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("yuke_dsh_test_{label}_{ts}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_workbuddy_quota_pool_and_overlay() {
        let dir = make_temp_dir("wb_pool");
        let now = 1_800_000_000_000i64;
        let exp_3d = now + 3 * 86_400_000;
        let exp_20d = now + 20 * 86_400_000;

        fs::create_dir_all(dir.join("workbuddy-vault").join("cn")).unwrap();
        fs::create_dir_all(dir.join("workbuddy-vault").join("global")).unwrap();
        fs::write(
            dir.join("workbuddy-vault").join("cn").join("acc1.json"),
            r#"{"accountId":"acc1","auth":{"token":"secret-never-read"},"account":{"nickname":"主账号甲"}}"#,
        )
        .unwrap();
        fs::write(
            dir.join("workbuddy-vault").join("global").join("g1.json"),
            r#"{"accountId":"g1","account":{"nickname":"intl@example.com"}}"#,
        )
        .unwrap();
        fs::write(
            dir.join(".workbuddy-host-heartbeat.json"),
            r#"{"pluginVersion":"5.41.0","pid":0}"#,
        )
        .unwrap();
        fs::write(
            dir.join(".workbuddy-pool.cn.json"),
            format!(
                r#"{{
                  "version": 1,
                  "rotation": {{ "accountId": "acc1", "atMs": {} }},
                  "probes": {{ "acc1": {{ "outcome": "ok" }} }},
                  "credits": {{
                    "acc1": {{
                      "atMs": {},
                      "credits": {{
                        "total": 150.5,
                        "expiringSoon": 0,
                        "packages": [
                          {{ "packageName": "裂变包A", "remain": 50.5, "size": 100, "monthly": false, "expiresAtMs": {} }},
                          {{ "packageName": "裂变包B", "remain": 100.0, "size": 100, "monthly": false, "expiresAtMs": {} }}
                        ]
                      }}
                    }}
                  }}
                }}"#,
                now - 10_000,
                now - 60_000,
                exp_3d,
                exp_20d
            ),
        )
        .unwrap();
        fs::write(
            dir.join(".workbuddy-pool.global.json"),
            format!(
                r#"{{
                  "version": 1,
                  "credits": {{
                    "g1": {{
                      "atMs": {},
                      "credits": {{
                        "total": 95.0,
                        "expiringSoon": 0,
                        "packages": [
                          {{ "packageName": "Free Plan", "remain": 95.0, "size": 100, "monthly": true, "refreshAtMs": {} }}
                        ]
                      }}
                    }}
                  }}
                }}"#,
                now - 120_000,
                exp_20d
            ),
        )
        .unwrap();

        let st = read_workbuddy_quota_at(&dir, None, now);
        assert!(st.available);
        assert_eq!(st.plugin_version, "5.41.0");
        assert_eq!(st.regions.len(), 2);
        let cn = &st.regions[0];
        assert_eq!(cn.region, "cn");
        assert!((cn.total_credits - 150.5).abs() < 0.01);
        assert!((cn.expiring_soon - 50.5).abs() < 0.01);
        assert_eq!(cn.active_account_name, "主账号甲");
        assert_eq!(cn.nearest_expiry_label, "3天后到期");

        let mut ov_regions = HashMap::new();
        ov_regions.insert(
            "cn".to_string(),
            WorkBuddyCliRegionOverlay {
                region: "cn".to_string(),
                signed_in: true,
                account_id: "acc1".to_string(),
                display_name: "主账号甲".to_string(),
                credits: Some(142.25),
                error: String::new(),
            },
        );
        ov_regions.insert(
            "global".to_string(),
            WorkBuddyCliRegionOverlay {
                region: "global".to_string(),
                signed_in: true,
                account_id: "g1".to_string(),
                display_name: "intl@example.com".to_string(),
                credits: None,
                error: "upstream 429".to_string(),
            },
        );
        let ov = WorkBuddyCliOverlay {
            fetched_at_ms: now,
            plugin_version: "5.41.0".to_string(),
            host_running: true,
            regions: ov_regions,
        };
        let st2 = read_workbuddy_quota_at(&dir, Some(&ov), now);
        assert!(st2.host_running);
        assert!((st2.regions[0].total_credits - 142.25).abs() < 0.01);
        assert!(st2.regions[0].live_overlaid);
        assert!((st2.regions[1].total_credits - 95.0).abs() < 0.01);
        assert_eq!(st2.regions[1].live_error, "upstream 429");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_parse_dsh_projcache_priority_and_empty() {
        let dir = make_temp_dir("dsh_proj");
        let active_fp = dir.join("session-abc123.json");
        fs::write(
            &active_fp,
            r#"{
              "version": 7,
              "record": {
                "identity": { "createdAt": 1797600000000, "cwd": "D:\\AI\\P" },
                "rows": {
                  "tokenUsage": { "val": { "totals": { "uncachedInputTokens": 1000, "outputTokens": 500, "cacheReadTokens": 8000, "cacheWriteTokens": 0 } } },
                  "sessionListMetadata": { "val": { "lastPromptAt": 1797650000000 } },
                  "modelSelection": { "val": { "lastUsed": { "provider": "mota", "model": "deepseek-ai/DeepSeek-V4-Pro-0813" } } },
                  "sessionStats": { "val": { "turns": 2, "steps": 10, "ttftMs": 5000, "ttftSteps": 5, "decodeMs": 10000, "decodeTokens": 500, "openStep": null } },
                  "turnBoundary": { "val": { "openTurnStartSeq": null } },
                  "title": { "val": "测试会话标题" }
                }
              }
            }"#,
        )
        .unwrap();

        let parsed = parse_dsh_projcache(&active_fp, "s1".to_string(), 1797750000000).unwrap();
        assert_eq!(parsed.session_id, "session-abc123");
        assert_eq!(parsed.ts_ms, 1797650000000);
        assert_eq!(parsed.model, "deepseek-v4-pro");
        assert_eq!(parsed.total_tokens, 9500);
        assert_eq!(parsed.steps, 10);
        assert_eq!(parsed.ttft_ms, Some(1000));
        assert_eq!(parsed.tps, Some(50.0));
        assert_eq!(parsed.title, "测试会话标题");
        assert!(!parsed.is_open);

        let empty_fp = dir.join("session-empty.json");
        fs::write(
            &empty_fp,
            r#"{"version":7,"record":{"rows":{"tokenUsage":{"val":{"totals":{"uncachedInputTokens":0,"outputTokens":0,"cacheReadTokens":0,"cacheWriteTokens":0}}}}}}"#,
        )
        .unwrap();
        assert!(parse_dsh_projcache(&empty_fp, "s2".to_string(), 1797750000000).is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_local_dsh_smoke_readonly() {
        let dsh_home = detect_dsh_home();
        if !dsh_home.exists() {
            return;
        }
        let wb = read_workbuddy_quota(&dsh_home, None);
        if dsh_home.join(".workbuddy-pool.cn.json").exists() {
            assert!(wb.available);
            assert!(wb
                .regions
                .iter()
                .any(|r| r.region == "cn" && r.account_count > 0));
        }
        let sp = dsh_home
            .join("storages")
            .join("session_projcache")
            .join("sessions");
        if sp.is_dir() {
            let mut non_empty = 0usize;
            for entry in fs::read_dir(&sp).unwrap().flatten() {
                let p = entry.path();
                if p.extension().and_then(|s| s.to_str()) == Some("json") {
                    if parse_dsh_projcache(&p, "st".to_string(), 0).is_some() {
                        non_empty += 1;
                    }
                }
            }
            assert!(non_empty > 0);
        }
    }
}
