// 家庭邀请码解析与一键自更新：从家庭组云端镜像（或 GitHub Release）下载新版，校验后原地替换并重启

use crate::cloud::{http_request, CloudCfg};
use crate::crypto::sha256;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::process::Command;
use std::time::Duration;

pub const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ClientUpdate {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub published_at: String,
    #[serde(default)]
    pub download_path: String,
    #[serde(default)]
    pub fallback_url: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
}

/// 语义化版本比较：remote 比 local 新时返回 true
pub fn is_newer(remote: &str, local: &str) -> bool {
    fn parts(s: &str) -> Vec<u64> {
        s.trim()
            .trim_start_matches(['v', 'V'])
            .split(['.', '-', '+'])
            .take(3)
            .map(|p| p.parse::<u64>().unwrap_or(0))
            .collect()
    }
    let (a, b) = (parts(remote), parts(local));
    for i in 0..3 {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if x != y {
            return x > y;
        }
    }
    false
}

fn b64url_decode(input: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'-' | b'+' => Some(62),
            b'_' | b'/' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = input
        .bytes()
        .filter(|c| !c.is_ascii_whitespace() && *c != b'=')
        .collect();
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits = 0;
    for c in clean {
        buf = (buf << 6) | val(c)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// 邀请码格式：HP1.<base64url(JSON {u: 云端地址, p: 同步路径, s: 签名密钥})>
pub fn parse_invite(code: &str) -> Result<CloudCfg, String> {
    let trimmed = code.trim();
    let raw = trimmed
        .strip_prefix("HP1.")
        .or_else(|| trimmed.strip_prefix("hp1."))
        .ok_or_else(|| "邀请码格式不正确（应以 HP1. 开头）".to_string())?;
    let bytes = b64url_decode(raw).ok_or_else(|| "邀请码格式不正确".to_string())?;
    let v: Value = serde_json::from_slice(&bytes).map_err(|_| "邀请码内容无法识别".to_string())?;
    let get = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let cfg = CloudCfg {
        cloud_url: get("u").trim_end_matches('/').to_string(),
        sync_path: get("p"),
        sign_secret: get("s"),
    };
    if !cfg.is_ready() {
        return Err("邀请码缺少云端地址或密钥".to_string());
    }
    Ok(cfg)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn verify_package(bytes: &[u8], u: &ClientUpdate) -> Result<(), String> {
    if bytes.len() < 512 * 1024 || bytes.get(..2) != Some(b"MZ".as_slice()) {
        return Err("下载内容不是有效的程序文件".to_string());
    }
    if !u.sha256.is_empty() && !hex(&sha256(bytes)).eq_ignore_ascii_case(u.sha256.trim()) {
        return Err("文件校验失败（SHA-256 不一致），已放弃更新".to_string());
    }
    Ok(())
}

/// 下载新版并原地替换当前 exe（保留原文件名，昵称识别不受影响），成功后拉起新进程
pub fn download_and_install(u: &ClientUpdate, cloud_url: &str) -> Result<(), String> {
    let mut urls = Vec::new();
    if !u.download_path.is_empty() && cloud_url.starts_with("http") {
        urls.push(format!("{}{}", cloud_url.trim_end_matches('/'), u.download_path));
    }
    if u.fallback_url.starts_with("https://") {
        urls.push(u.fallback_url.clone());
    }

    let mut last_err = "没有可用的下载地址".to_string();
    let mut package = None;
    for url in &urls {
        match http_request(url, "GET", "", &[], 96 * 1024 * 1024) {
            Ok((200, bytes)) => match verify_package(&bytes, u) {
                Ok(()) => {
                    package = Some(bytes);
                    break;
                }
                Err(e) => last_err = e,
            },
            Ok((code, _)) => last_err = format!("下载失败（HTTP {code}）"),
            Err(e) => last_err = format!("下载失败：{e}"),
        }
    }
    let package = package.ok_or(last_err)?;

    let cur = std::env::current_exe().map_err(|e| format!("无法定位当前程序：{e}"))?;
    let old = cur.with_extension("exe.old");
    let _ = fs::remove_file(&old);
    // Windows 允许重命名正在运行的 exe：先把自己挪开，再把新版写回原路径
    fs::rename(&cur, &old).map_err(|e| format!("无法替换当前程序：{e}"))?;
    if let Err(e) = fs::write(&cur, &package) {
        let _ = fs::rename(&old, &cur);
        return Err(format!("写入新版本失败：{e}"));
    }
    if let Err(e) = Command::new(&cur).arg("--after-update").spawn() {
        let _ = fs::remove_file(&cur);
        let _ = fs::rename(&old, &cur);
        return Err(format!("启动新版本失败：{e}"));
    }
    Ok(())
}

/// 新版启动后清理旧版残留（旧进程可能还在退出，稍作重试）
pub fn cleanup_old_binary() {
    std::thread::spawn(|| {
        let Ok(cur) = std::env::current_exe() else {
            return;
        };
        let old = cur.with_extension("exe.old");
        for _ in 0..30 {
            if !old.exists() || fs::remove_file(&old).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_compare() {
        assert!(is_newer("1.5.1", "1.5.0"));
        assert!(is_newer("v2.0.0", "1.9.9"));
        assert!(!is_newer("1.5.0", "1.5.0"));
        assert!(!is_newer("1.4.9", "1.5.0"));
    }

    #[test]
    fn invite_roundtrip() {
        // {"u":"https://a.example","p":"/v1/t/x","s":"k"}
        let code = "HP1.eyJ1IjoiaHR0cHM6Ly9hLmV4YW1wbGUiLCJwIjoiL3YxL3QveCIsInMiOiJrIn0";
        let cfg = parse_invite(code).unwrap();
        assert_eq!(cfg.cloud_url, "https://a.example");
        assert_eq!(cfg.sync_path, "/v1/t/x");
        assert_eq!(cfg.sign_secret, "k");
        assert!(parse_invite("abc").is_err());
    }
}
