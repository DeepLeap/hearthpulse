// 与可 | YUKE 算力脉搏 — YASB 顶栏极速读数器 V2（纯控制台子系统，仅依赖 std + serde_json）
// 严禁添加 windows_subsystem = "windows"，以确保 stdout 正常输出至 YASB CustomWidget。

use serde_json::{json, Value};
use std::fs;
use std::io::{self, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const STALE_THRESHOLD_MS: i64 = 12_000;
const AUTOSTART_THROTTLE_MS: i64 = 15_000;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
const FALLBACK_DAEMON_EXE: &str = r"D:\AI\APP\Yuke\yuke-agent-pulse\YukeAgentPulse.exe";

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn yuke_appdata_dir() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        if !appdata.trim().is_empty() {
            return PathBuf::from(appdata).join("Yuke");
        }
    }
    let home = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home)
        .join("AppData")
        .join("Roaming")
        .join("Yuke")
}

fn resolve_daemon_exe() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("YukeAgentPulse.exe");
            if sibling.exists() {
                return sibling;
            }
        }
    }
    PathBuf::from(FALLBACK_DAEMON_EXE)
}

fn maybe_autostart_daemon(yuke_dir: &Path, now: i64) {
    let ts_file = yuke_dir.join("pulse-autostart.ts");
    if let Ok(content) = fs::read_to_string(&ts_file) {
        if let Ok(raw) = content.trim().parse::<i64>() {
            let last_ms = if raw > 0 && raw < 10_000_000_000 {
                raw * 1000
            } else {
                raw
            };
            if now.saturating_sub(last_ms) < AUTOSTART_THROTTLE_MS {
                return;
            }
        }
    }

    let _ = fs::create_dir_all(yuke_dir);
    let _ = fs::write(&ts_file, now.to_string());

    let daemon_exe = resolve_daemon_exe();
    if !daemon_exe.exists() {
        return;
    }

    // 显式置空标准流并尝试脱离父 Job，防止管道或作业对象阻塞 YASB
    let try_breakaway = Command::new(&daemon_exe)
        .arg("--daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB)
        .spawn();
    if try_breakaway.is_err() {
        let _ = Command::new(&daemon_exe)
            .arg("--daemon")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
            .spawn();
    }
}

fn read_bridge_json(path: &Path) -> Option<Value> {
    for attempt in 0..2 {
        if let Ok(text) = fs::read_to_string(path) {
            if let Ok(val) = serde_json::from_str::<Value>(&text) {
                return Some(val);
            }
        }
        if attempt == 0 {
            std::thread::sleep(Duration::from_millis(3));
        }
    }
    None
}

fn fmt_one_dec_trim(val: f64, unit: &str) -> String {
    let s = format!("{val:.1}");
    if let Some(trimmed) = s.strip_suffix(".0") {
        format!("{trimmed}{unit}")
    } else {
        format!("{s}{unit}")
    }
}

fn fmt_tokens_compact(tokens: u64) -> String {
    if tokens == 0 {
        return "0".to_string();
    }
    let f = tokens as f64;
    if f >= 1e9 {
        fmt_one_dec_trim(f / 1e9, "B")
    } else if f >= 1e6 {
        fmt_one_dec_trim(f / 1e6, "M")
    } else if f >= 1e3 {
        fmt_one_dec_trim(f / 1e3, "K")
    } else {
        tokens.to_string()
    }
}

fn fmt_cost_compact(cost: f64) -> String {
    let c = if cost.is_finite() && cost > 0.0 {
        cost
    } else {
        0.0
    };
    if c >= 100.0 {
        format!("${c:.0}")
    } else if c >= 1.0 {
        format!("${c:.1}")
    } else {
        format!("${c:.2}")
    }
}

fn fmt_speed_text(tps: f64) -> String {
    if !tps.is_finite() || tps < 0.05 {
        "0.0 tok/s".to_string()
    } else if tps >= 1000.0 {
        format!("{:.1}K tok/s", tps / 1000.0)
    } else {
        format!("{tps:.1} tok/s")
    }
}

fn shorten_actor_name(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    // 截断“ · 模型名”等冗长尾缀，保证悬浮提示紧凑易扫视
    let core = trimmed
        .split(" · ")
        .next()
        .unwrap_or(trimmed)
        .split("（")
        .next()
        .unwrap_or(trimmed)
        .trim();
    if core.chars().count() > 10 {
        core.chars().take(10).collect()
    } else {
        core.to_string()
    }
}

fn build_placeholder() -> Value {
    json!({
        "text": "0.0 tok/s",
        "alt": "0.0 tok/s",
        "tooltip": "实时：0.0 tok/s（同步中）\n今日：正在连接算力守护",
    })
}

fn build_output(v: &Value) -> Value {
    let active_count = v.get("active_count").and_then(|x| x.as_u64()).unwrap_or(0);
    let stalled = v.get("stalled").and_then(|x| x.as_bool()).unwrap_or(false);
    let tps = v
        .get("output_tps")
        .or_else(|| v.get("aggregate_tps"))
        .and_then(|x| x.as_f64())
        .filter(|x| x.is_finite() && *x >= 0.0)
        .unwrap_or(0.0);
    let top_bot_name = v
        .get("top_bot_name")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim();
    let today_tokens = v.get("today_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
    let today_cost_usd = v
        .get("today_cost_usd")
        .and_then(|x| x.as_f64())
        .filter(|x| x.is_finite() && *x >= 0.0)
        .unwrap_or(0.0);

    // 1. text：永远直显纯粹实时速度（单速码表制，不含 "AI " 前缀，严禁文字盖住速率）
    let display_tps = if stalled && tps < 0.05 { 0.0 } else { tps };
    let text = fmt_speed_text(display_tps);

    // 2. alt：中键切换紧凑今日总额
    let alt = format!(
        "{} · {}",
        fmt_tokens_compact(today_tokens),
        fmt_cost_compact(today_cost_usd)
    );

    // 3. tooltip：极致精简 2 短行（去掉操作说明书废话）
    let tok_compact = fmt_tokens_compact(today_tokens);
    let line1 = if display_tps >= 0.05 || active_count > 0 {
        let short_name = shorten_actor_name(top_bot_name);
        let actor_tag = if active_count >= 2 {
            format!("{active_count} 个并行")
        } else if !short_name.is_empty() {
            short_name
        } else {
            "运行中".to_string()
        };
        let stall_tag = if stalled { " · 停滞" } else { "" };
        format!("实时：{display_tps:.1} tok/s（{actor_tag}）{stall_tag}")
    } else {
        "实时：0.0 tok/s（待命）".to_string()
    };
    let line2 = format!("今日：{tok_compact} Token · ${today_cost_usd:.2}");

    json!({
        "text": text,
        "alt": alt,
        "tooltip": format!("{line1}\n{line2}"),
    })
}

fn main() {
    let now = now_ms();
    let yuke_dir = yuke_appdata_dir();
    let bridge_path = yuke_dir.join("agent-pulse-live.json");

    let output = match read_bridge_json(&bridge_path) {
        Some(v) => {
            let ts = v.get("ts").and_then(|x| x.as_i64()).unwrap_or(0);
            if ts > 0 && now.saturating_sub(ts) <= STALE_THRESHOLD_MS {
                build_output(&v)
            } else {
                maybe_autostart_daemon(&yuke_dir, now);
                build_placeholder()
            }
        }
        None => {
            maybe_autostart_daemon(&yuke_dir, now);
            build_placeholder()
        }
    };

    let line = serde_json::to_string(&output).unwrap_or_else(|_| {
        r#"{"text":"0.0 tok/s","alt":"0.0 tok/s","tooltip":"实时：0.0 tok/s（待命）\n今日：0 Token · $0.00"}"#
            .to_string()
    });
    let mut stdout = io::stdout().lock();
    let _ = stdout.write_all(line.as_bytes());
    let _ = stdout.write_all(b"\n");
    let _ = stdout.flush();
}
