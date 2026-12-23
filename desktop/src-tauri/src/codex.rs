// 与可 | YUKE 算力脉搏 — Codex 本地会话库（state_5.sqlite）历史补齐与纯本地剩余额度直读模块
// 严格遵循零凭据接触红线：仅只读本地会话 JSONL 与 state_5.sqlite，绝不读取 auth.json 或任何令牌凭据。

use crate::telemetry::{now_ms, QuotaWindowItem};
use chrono::{DateTime, Local, TimeZone, Utc};
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

const TAIL_READ_BYTES: u64 = 512 * 1024;
const HEAD_SCAN_LINES: usize = 16;
const MAX_QUOTA_FILES: usize = 28;

#[derive(Debug, Clone, Serialize)]
pub struct CodexQuotaAccount {
    pub account_id: String,
    pub short_id: String,
    pub plan_type: String,
    pub plan_label: String,
    pub limit_id: String,
    pub observed_at_ms: i64,
    pub observed_label: String,
    pub is_active: bool,
    pub primary: Option<QuotaWindowItem>,
    pub secondary: Option<QuotaWindowItem>,
    pub has_credits: bool,
    pub unlimited: bool,
    pub credits_balance: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CodexQuotaStatus {
    pub available: bool,
    pub plan_label: String,
    pub observed_at_ms: i64,
    pub source_note: String,
    pub active: Option<CodexQuotaAccount>,
    pub accounts: Vec<CodexQuotaAccount>,
}

#[derive(Debug, Clone)]
pub struct CodexStateThread {
    pub id: String,
    pub model: String,
    pub tokens_used: u64,
    pub ts_ms: i64,
    pub title: String,
    pub rollout_path: PathBuf,
}

pub fn normalize_win_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix(r"\\?\")
        .or_else(|| trimmed.strip_prefix("//?/"))
        .unwrap_or(trimmed);
    PathBuf::from(stripped)
}

fn open_ro(path: &Path) -> Option<Connection> {
    if !path.is_file() {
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

fn norm_epoch_ms(raw: i64) -> i64 {
    if raw <= 0 {
        0
    } else if raw < 10_000_000_000 {
        raw.saturating_mul(1000)
    } else {
        raw
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let clean = s.replace(['\r', '\n'], " ");
    let trimmed = clean.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let prefix: String = trimmed.chars().take(max_chars).collect();
    format!("{prefix}…")
}

/// 读取 ~/.codex/state_5.sqlite 中所有有 Token 消耗的线程记录（用于补齐已被 Codex 自动滚动清理的 7 天前 JSONL）
pub fn load_codex_state_threads(state_db: &Path) -> Vec<CodexStateThread> {
    let mut out = Vec::new();
    let Some(conn) = open_ro(state_db) else {
        return out;
    };
    let Ok(mut st) = conn.prepare(
        "SELECT id, model, tokens_used, created_at, updated_at, updated_at_ms, title, cwd, rollout_path \
         FROM threads WHERE tokens_used > 0",
    ) else {
        return out;
    };
    let Ok(rows) = st.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1).ok().flatten().unwrap_or_default(),
            row.get::<_, i64>(2).unwrap_or(0),
            row.get::<_, i64>(3).unwrap_or(0),
            row.get::<_, i64>(4).unwrap_or(0),
            row.get::<_, Option<i64>>(5).ok().flatten().unwrap_or(0),
            row.get::<_, Option<String>>(6).ok().flatten().unwrap_or_default(),
            row.get::<_, Option<String>>(7).ok().flatten().unwrap_or_default(),
            row.get::<_, Option<String>>(8).ok().flatten().unwrap_or_default(),
        ))
    }) else {
        return out;
    };

    for (id, model, tokens_used, created_at, updated_at, updated_at_ms, title, cwd, rollout_path) in
        rows.flatten()
    {
        if id.is_empty() || tokens_used <= 0 {
            continue;
        }
        let ts_ms = if updated_at_ms > 0 {
            norm_epoch_ms(updated_at_ms)
        } else if updated_at > 0 {
            norm_epoch_ms(updated_at)
        } else {
            norm_epoch_ms(created_at)
        };
        if ts_ms <= 0 {
            continue;
        }
        let display_title = if !title.trim().is_empty() {
            truncate_chars(&title, 48)
        } else if !cwd.trim().is_empty() {
            Path::new(&cwd)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("Codex 历史会话")
                .to_string()
        } else {
            "Codex 历史会话".to_string()
        };
        out.push(CodexStateThread {
            id,
            model: if model.trim().is_empty() {
                "gpt-6.3-astra".to_string()
            } else {
                model
            },
            tokens_used: tokens_used as u64,
            ts_ms,
            title: format!("{display_title}（历史归档）"),
            rollout_path: normalize_win_path(&rollout_path),
        });
    }
    out
}

/// 查出最近在 state_5.sqlite 中活跃且磁盘仍存在的 rollout JSONL 路径，解决跨日老会话目录漏扫
pub fn load_codex_recent_rollout_paths(state_db: &Path, min_updated_sec: i64, limit: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Some(conn) = open_ro(state_db) else {
        return out;
    };
    let Ok(mut st) = conn.prepare(
        "SELECT rollout_path FROM threads WHERE updated_at >= ?1 AND rollout_path IS NOT NULL AND rollout_path != '' \
         ORDER BY updated_at DESC LIMIT ?2",
    ) else {
        return out;
    };
    if let Ok(rows) = st.query_map(rusqlite::params![min_updated_sec, limit as i64], |row| {
        row.get::<_, String>(0)
    }) {
        let mut seen: HashSet<PathBuf> = HashSet::new();
        for raw in rows.flatten() {
            let p = normalize_win_path(&raw);
            if p.is_file() && seen.insert(p.clone()) {
                out.push(p);
            }
        }
    }
    out
}

fn format_plan_label(plan: &str) -> String {
    match plan.trim().to_lowercase().as_str() {
        "team" => "Team".to_string(),
        "plus" => "Plus".to_string(),
        "pro" => "Pro".to_string(),
        "enterprise" => "Enterprise".to_string(),
        "edu" => "Edu".to_string(),
        "free" => "Free".to_string(),
        "" => "Codex".to_string(),
        other => {
            let mut chs = other.chars();
            match chs.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chs.as_str()),
                None => "Codex".to_string(),
            }
        }
    }
}

fn short_account_id(aid: &str) -> String {
    let t = aid.trim();
    if t.is_empty() {
        return "默认账号".to_string();
    }
    let tail: String = t.chars().rev().take(6).collect::<String>().chars().rev().collect();
    format!("…{tail}")
}

fn format_observed_label(ts_ms: i64, now: i64) -> String {
    if ts_ms <= 0 {
        return String::new();
    }
    let Some(dt) = Local.timestamp_millis_opt(ts_ms).single() else {
        return String::new();
    };
    let now_dt = Local.timestamp_millis_opt(now).single().unwrap_or_else(Local::now);
    if dt.format("%Y-%m-%d").to_string() == now_dt.format("%Y-%m-%d").to_string() {
        dt.format("%H:%M").to_string()
    } else {
        dt.format("%m-%d %H:%M").to_string()
    }
}

fn format_window_label(window_minutes: u64, fallback_id: &str) -> (String, String) {
    if window_minutes == 300 || (window_minutes > 0 && window_minutes <= 360) {
        let hrs = (window_minutes + 59) / 60;
        if hrs == 5 {
            return ("5h".to_string(), "5h 额度".to_string());
        }
        return (format!("{hrs}h"), format!("{hrs}h 额度"));
    }
    if window_minutes >= 7200 {
        let days = (window_minutes + 720) / 1440;
        if days == 7 {
            return ("weekly".to_string(), "周额度".to_string());
        }
        return (format!("{days}d"), format!("{days}天额度"));
    }
    if window_minutes >= 60 {
        let hrs = window_minutes / 60;
        return (format!("{hrs}h"), format!("{hrs}h 额度"));
    }
    if fallback_id == "secondary" {
        ("weekly".to_string(), "周额度".to_string())
    } else {
        ("5h".to_string(), "5h 额度".to_string())
    }
}

fn format_reset_label(resets_at_ms: i64, now: i64) -> (String, String, bool) {
    if resets_at_ms <= 0 {
        return (String::new(), String::new(), false);
    }
    let rfc = Utc
        .timestamp_millis_opt(resets_at_ms)
        .single()
        .map(|dt| dt.to_rfc3339())
        .unwrap_or_default();
    let diff_sec = (resets_at_ms - now) / 1000;
    if diff_sec <= 0 {
        return (rfc, "已到重置窗口".to_string(), true);
    }
    let days = diff_sec / 86_400;
    let hours = (diff_sec % 86_400) / 3_600;
    let mins = (diff_sec % 3_600) / 60;
    let label = if days > 0 {
        format!("{days}天 {hours}小时后重置")
    } else if hours > 0 {
        format!("{hours}小时 {mins}分后重置")
    } else if mins > 0 {
        format!("{mins}分后重置")
    } else {
        "即将重置".to_string()
    };
    (rfc, label, false)
}

fn parse_window(win_val: Option<&Value>, fallback_id: &str, now: i64) -> Option<QuotaWindowItem> {
    let w = win_val?.as_object()?;
    let used = w
        .get("used_percent")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())?;
    let window_minutes = w
        .get("window_minutes")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let resets_raw = w
        .get("resets_at")
        .and_then(Value::as_i64)
        .or_else(|| w.get("resets_at").and_then(Value::as_f64).map(|f| f as i64))
        .unwrap_or(0);
    let resets_ms = norm_epoch_ms(resets_raw);
    let (id, label) = format_window_label(window_minutes, fallback_id);
    let (reset_time, reset_label, stale) = format_reset_label(resets_ms, now);
    let rem = ((100.0 - used).clamp(0.0, 100.0) * 10.0).round() / 10.0;
    Some(QuotaWindowItem {
        id,
        label,
        remaining_pct: rem,
        reset_time,
        reset_label,
        stale,
    })
}

fn parse_credits_balance(v: Option<&Value>) -> Option<f64> {
    let val = v?;
    if let Some(n) = val.as_f64() {
        if n.is_finite() {
            return Some((n * 100.0).round() / 100.0);
        }
    }
    if let Some(s) = val.as_str() {
        if let Ok(n) = s.trim().parse::<f64>() {
            if n.is_finite() {
                return Some((n * 100.0).round() / 100.0);
            }
        }
    }
    None
}

#[derive(Clone)]
struct ParsedRateLimit {
    account_id: String,
    limit_id: String,
    plan_type: String,
    observed_at_ms: i64,
    primary: Option<QuotaWindowItem>,
    secondary: Option<QuotaWindowItem>,
    has_credits: bool,
    unlimited: bool,
    credits_balance: Option<f64>,
}

fn parse_rate_limit_from_line(line: &str, account_id: &str, now: i64) -> Option<ParsedRateLimit> {
    if !line.contains("\"rate_limits\"") || !line.contains("\"token_count\"") {
        return None;
    }
    let obj: Value = serde_json::from_str(line).ok()?;
    if obj.get("type").and_then(Value::as_str) != Some("event_msg") {
        return None;
    }
    let payload = obj.get("payload")?;
    if payload.get("type").and_then(Value::as_str) != Some("token_count") {
        return None;
    }
    let rl = payload.get("rate_limits")?.as_object()?;
    let limit_id = rl
        .get("limit_id")
        .and_then(Value::as_str)
        .unwrap_or("codex")
        .trim()
        .to_lowercase();
    let plan_type = rl
        .get("plan_type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let primary = parse_window(rl.get("primary"), "primary", now);
    let secondary = parse_window(rl.get("secondary"), "secondary", now);
    let credits_obj = rl.get("credits").and_then(Value::as_object);
    let has_credits = credits_obj
        .and_then(|c| c.get("has_credits"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let unlimited = credits_obj
        .and_then(|c| c.get("unlimited"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let credits_balance = credits_obj.and_then(|c| parse_credits_balance(c.get("balance")));

    // 过滤无窗口且无点数的占位事件（如空 premium 占位）
    if primary.is_none() && secondary.is_none() && !has_credits && !unlimited {
        return None;
    }
    // 若非主 codex limit 且没有窗口数据，则忽略
    if limit_id != "codex" && primary.is_none() && secondary.is_none() {
        return None;
    }

    let observed_at_ms = obj
        .get("timestamp")
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.timestamp_millis())
        .unwrap_or(0);
    if observed_at_ms <= 0 {
        return None;
    }

    Some(ParsedRateLimit {
        account_id: account_id.to_string(),
        limit_id: if limit_id.is_empty() {
            "codex".to_string()
        } else {
            limit_id
        },
        plan_type,
        observed_at_ms,
        primary,
        secondary,
        has_credits,
        unlimited,
        credits_balance,
    })
}

fn scan_file_rate_limits(fp: &Path, now: i64) -> Vec<ParsedRateLimit> {
    let Ok(mut file) = File::open(fp) else {
        return Vec::new();
    };
    let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if file_len == 0 {
        return Vec::new();
    }

    // 1. 从文件头部快速读取 creator_account_id
    let mut account_id = String::new();
    {
        let mut head_reader = BufReader::with_capacity(8 * 1024, &file);
        let mut line = String::new();
        for _ in 0..HEAD_SCAN_LINES {
            line.clear();
            let Ok(n) = head_reader.read_line(&mut line) else {
                break;
            };
            if n == 0 {
                break;
            }
            if line.contains("\"session_meta\"") {
                if let Ok(obj) = serde_json::from_str::<Value>(&line) {
                    if obj.get("type").and_then(Value::as_str) == Some("session_meta") {
                        if let Some(aid) = obj
                            .get("payload")
                            .and_then(|p| p.get("creator_account_id"))
                            .and_then(Value::as_str)
                        {
                            account_id = aid.trim().to_string();
                        }
                        break;
                    }
                }
            }
        }
    }

    // 2. 优先读取文件尾部 512KB 内的 rate_limits 事件
    let mut found = Vec::new();
    let start = file_len.saturating_sub(TAIL_READ_BYTES);
    if file.seek(SeekFrom::Start(start)).is_ok() {
        let mut buf = Vec::with_capacity((file_len - start) as usize);
        if file.read_to_end(&mut buf).is_ok() {
            let text = String::from_utf8_lossy(&buf);
            let mut lines = text.lines();
            if start > 0 {
                let _ = lines.next(); // 丢弃可能被截断的首行
            }
            for line in lines {
                if let Some(parsed) = parse_rate_limit_from_line(line, &account_id, now) {
                    found.push(parsed);
                }
            }
        }
    }
    found
}

fn file_mtime_ms(p: &Path) -> i64 {
    fs::metadata(p)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 纯本地只读 Codex 剩余额度（不接触 auth.json，不发起外网请求）
pub fn read_codex_quota(sessions_dir: &Path, state_db: &Path) -> CodexQuotaStatus {
    read_codex_quota_at(sessions_dir, state_db, now_ms())
}

fn read_codex_quota_at(sessions_dir: &Path, state_db: &Path, now: i64) -> CodexQuotaStatus {
    let mut candidate_set: HashSet<PathBuf> = HashSet::new();
    let mut candidates: Vec<(i64, PathBuf)> = Vec::new();

    // 1. 收集最近 4 天日期目录下的会话文件
    let local_now = Local::now();
    for offset_days in 0..4i64 {
        let dt = local_now - chrono::Duration::days(offset_days);
        let day_dir = sessions_dir
            .join(format!("{:04}", dt.format("%Y")))
            .join(format!("{:02}", dt.format("%m")))
            .join(format!("{:02}", dt.format("%d")));
        if let Ok(entries) = fs::read_dir(&day_dir) {
            for e in entries.flatten() {
                let fp = e.path();
                if fp.extension().and_then(|s| s.to_str()) != Some("jsonl") {
                    continue;
                }
                if candidate_set.insert(fp.clone()) {
                    candidates.push((file_mtime_ms(&fp), fp));
                }
            }
        }
    }

    // 2. 补充 state_5.sqlite 中最近更新的现存 rollout 文件（覆盖跨日老目录续聊）
    let recent_cutoff_sec = (now / 1000).saturating_sub(7 * 86_400);
    for fp in load_codex_recent_rollout_paths(state_db, recent_cutoff_sec, 20) {
        if candidate_set.insert(fp.clone()) {
            candidates.push((file_mtime_ms(&fp), fp));
        }
    }

    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    candidates.truncate(MAX_QUOTA_FILES);

    // 按 (account_id, plan_type) 合并：保留最新主窗口与最新非空 credits.balance
    let mut by_key: HashMap<(String, String), (ParsedRateLimit, Option<(i64, f64)>)> =
        HashMap::new();

    for (_, fp) in candidates {
        let events = scan_file_rate_limits(&fp, now);
        for ev in events {
            let key = (ev.account_id.clone(), ev.plan_type.clone());
            let entry = by_key.entry(key).or_insert_with(|| {
                let bal = ev.credits_balance.map(|b| (ev.observed_at_ms, b));
                (ev.clone(), bal)
            });
            if let Some(b) = ev.credits_balance {
                let update_bal = entry
                    .1
                    .map(|(old_ts, _)| ev.observed_at_ms >= old_ts)
                    .unwrap_or(true);
                if update_bal {
                    entry.1 = Some((ev.observed_at_ms, b));
                }
            }
            if ev.observed_at_ms >= entry.0.observed_at_ms {
                entry.0 = ev;
            }
        }
    }

    let mut accounts: Vec<CodexQuotaAccount> = by_key
        .into_values()
        .map(|(ev, latest_bal)| {
            let credits_balance = ev.credits_balance.or_else(|| latest_bal.map(|(_, b)| b));
            CodexQuotaAccount {
                short_id: short_account_id(&ev.account_id),
                account_id: ev.account_id,
                plan_label: format_plan_label(&ev.plan_type),
                plan_type: ev.plan_type,
                limit_id: ev.limit_id,
                observed_label: format_observed_label(ev.observed_at_ms, now),
                observed_at_ms: ev.observed_at_ms,
                is_active: false,
                primary: ev.primary,
                secondary: ev.secondary,
                has_credits: ev.has_credits || credits_balance.map(|v| v > 0.0).unwrap_or(false),
                unlimited: ev.unlimited,
                credits_balance,
            }
        })
        .collect();

    accounts.sort_by(|a, b| b.observed_at_ms.cmp(&a.observed_at_ms));
    if let Some(first) = accounts.first_mut() {
        first.is_active = true;
    }

    if let Some(active) = accounts.first().cloned() {
        let obs = if active.observed_label.is_empty() {
            String::new()
        } else {
            format!("（{} 更新）", active.observed_label)
        };
        let multi = if accounts.len() > 1 {
            format!(" · 近期共 {} 个账号快照", accounts.len())
        } else {
            String::new()
        };
        CodexQuotaStatus {
            available: true,
            plan_label: active.plan_label.clone(),
            observed_at_ms: active.observed_at_ms,
            source_note: format!("纯本地直读 Codex 会话额度快照{obs}{multi}"),
            active: Some(active),
            accounts,
        }
    } else {
        CodexQuotaStatus {
            available: false,
            plan_label: String::new(),
            observed_at_ms: 0,
            source_note: "暂未读取到 Codex 近期会话中的额度快照（发送一次对话后自动同步）".to_string(),
            active: None,
            accounts: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_win_path() {
        let p = normalize_win_path(r"\\?\C:\Users\test\.codex\sessions\a.jsonl");
        assert_eq!(p, PathBuf::from(r"C:\Users\test\.codex\sessions\a.jsonl"));
    }

    #[test]
    fn test_parse_rate_limit_valid_and_skip_empty_premium() {
        let now = 1_798_000_000_000i64;
        let valid = r#"{"timestamp":"2026-12-23T04:28:57.264Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{"limit_id":"codex","primary":{"used_percent":45.0,"window_minutes":300,"resets_at":1798017377},"secondary":{"used_percent":88.0,"window_minutes":10080,"resets_at":1798458976},"credits":{"has_credits":true,"unlimited":false,"balance":"1040.3682"},"plan_type":"team"}}}"#;
        let parsed = parse_rate_limit_from_line(valid, "acct-123456", now).expect("should parse");
        assert_eq!(parsed.plan_type, "team");
        assert_eq!(parsed.primary.as_ref().unwrap().remaining_pct, 55.0);
        assert_eq!(parsed.secondary.as_ref().unwrap().remaining_pct, 12.0);
        assert_eq!(parsed.credits_balance, Some(1040.37));

        let empty_prem = r#"{"timestamp":"2026-12-23T03:00:25.143Z","type":"event_msg","payload":{"type":"token_count","rate_limits":{"limit_id":"premium","primary":null,"secondary":null,"credits":{"has_credits":false,"unlimited":false,"balance":"0"},"plan_type":"plus"}}}"#;
        assert!(parse_rate_limit_from_line(empty_prem, "acct-123456", now).is_none());
    }
}
