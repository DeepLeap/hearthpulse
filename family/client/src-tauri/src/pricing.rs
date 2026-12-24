// 内置 Antigravity 主流模型名称归一化与官方参考单价表（USD / 1M Token）

#[derive(Debug, Clone)]
pub struct ModelPrice {
    pub key: String,
    pub display_name: String,
    pub input: f64,
    pub output: f64,
    pub cached: f64,
    pub cache_write: f64,
}

pub fn normalize_model_id(raw: &str) -> String {
    let mut s = raw.trim().to_lowercase();
    if s.is_empty() {
        return "unknown".to_string();
    }
    if let Some(last) = s.rsplit('/').find(|seg| !seg.is_empty()) {
        s = last.to_string();
    }

    // 处理 Antigravity 编排器与辅助子模型别名
    if s.contains("orchestrator-neon") {
        return "gemini-4-neon".to_string();
    }
    if s.contains("orchestrator-carbon") {
        return "gemini-4-carbon".to_string();
    }
    if s.contains("flash-worker") {
        return "gemini-4-hydrogen".to_string();
    }

    // 去掉日期尾缀（如 -0813 / -20261214）
    if let Some(idx) = s.rfind('-') {
        let tail = &s[idx + 1..];
        if (tail.len() == 4 || tail.len() == 8) && tail.chars().all(|c| c.is_ascii_digit()) {
            s.truncate(idx);
        }
    }

    // 循环去除档位与思考强度尾缀（如 -tiered-high / -xhigh / -thinking）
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

pub fn lookup_price(raw_model: &str) -> ModelPrice {
    let norm = normalize_model_id(raw_model);

    let known: Option<(&str, f64, f64, f64, f64)> = match norm.as_str() {
        "gemini-4-neon" => Some(("Gemini 4 Neon", 3.0, 15.0, 0.15, 0.0)),
        "gemini-4-carbon" => Some(("Gemini 4 Carbon", 4.0, 20.0, 0.20, 0.0)),
        "gemini-4-hydrogen" => Some(("Gemini 4 Hydrogen", 1.5, 7.5, 0.075, 0.0)),
        "gemini-4-argon" => Some(("Gemini 4 Argon", 4.0, 20.0, 0.20, 0.0)),
        "gemini-3.9-flash" => Some(("Gemini 3.9 Flash", 0.8, 4.0, 0.08, 0.0)),
        "gemini-3.8-pro" => Some(("Gemini 3.8 Pro", 4.0, 18.0, 0.40, 0.0)),
        "gemini-3.8-flash" | "gemini-3.8-flash-n" => Some(("Gemini 3.8 Flash", 0.75, 3.75, 0.075, 0.0)),
        "gemini-3.7-flash" | "gemini-3.6-flash" => Some(("Gemini 3 Flash", 0.75, 3.75, 0.075, 0.0)),
        "gemini-3.5-flash" => Some(("Gemini 3.5 Flash", 1.5, 9.0, 0.15, 0.0)),
        "gemini-3.5-flash-lite" => Some(("Gemini 3.5 Flash Lite", 0.30, 2.50, 0.03, 0.0)),
        "gemini-3.1-pro" => Some(("Gemini 3.1 Pro", 2.0, 12.0, 0.20, 0.0)),
        "gemini-2.5-pro" => Some(("Gemini 2.5 Pro", 1.25, 10.0, 0.125, 0.0)),
        "gemini-2.5-flash" => Some(("Gemini 2.5 Flash", 0.30, 2.50, 0.03, 0.0)),
        "claude-opus-5-5" | "claude-opus-5.5" => Some(("Claude Opus 5.5", 4.0, 20.0, 0.20, 5.0)),
        "claude-sonnet-5-5" | "claude-sonnet-5.5" => Some(("Claude Sonnet 5.5", 2.0, 10.0, 0.10, 2.5)),
        "claude-opus-4-6" | "claude-opus-4.6" => Some(("Claude Opus 4.6", 5.0, 25.0, 0.50, 6.25)),
        "claude-sonnet-4-6" | "claude-sonnet-4.6" => Some(("Claude Sonnet 4.6", 3.0, 15.0, 0.30, 3.75)),
        "claude-3-7-sonnet" | "claude-3-5-sonnet" => Some(("Claude Sonnet", 3.0, 15.0, 0.30, 3.75)),
        "claude-3-5-haiku" => Some(("Claude Haiku", 1.0, 5.0, 0.10, 1.25)),
        "gpt-oss-120b" => Some(("GPT-OSS 120B", 0.40, 1.60, 0.10, 0.0)),
        // xAI 官方短上下文标价（USD / 1M Token），2026-12-17。长上下文档与 Fast 倍率不在会话合计里，有 costUsdTicks 时优先用记录费用。
        "grok-4.7" => Some(("Grok 4.7", 2.0, 6.0, 0.50, 2.0)),
        "grok-4.7-fast" => Some(("Grok 4.7 Fast", 4.0, 12.0, 1.0, 4.0)),
        "grok-4.6" => Some(("Grok 4.6", 2.0, 6.0, 0.50, 2.0)),
        "grok-4.5" => Some(("Grok 4.5", 2.0, 6.0, 0.30, 2.0)),
        "grok-4.3" => Some(("Grok 4.3", 1.25, 2.50, 0.20, 1.25)),
        _ => None,
    };

    if let Some((display, input, output, cached, cw)) = known {
        return ModelPrice {
            key: norm,
            display_name: display.to_string(),
            input,
            output,
            cached,
            cache_write: cw,
        };
    }

    // 模型家族兜底
    let (input, output, cached, cw) = if norm.contains("claude") && norm.contains("opus") {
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
    } else if norm.contains("grok") && norm.contains("fast") {
        (4.0, 12.0, 1.0, 4.0)
    } else if norm.contains("grok") {
        (2.0, 6.0, 0.50, 2.0)
    } else {
        (2.0, 10.0, 0.15, 0.0)
    };

    ModelPrice {
        display_name: pretty_model_name(&norm),
        key: norm,
        input,
        output,
        cached,
        cache_write: cw,
    }
}

pub fn estimate_cost_usd(
    raw_model: &str,
    input_tokens: u64,
    output_tokens: u64,
    cached_tokens: u64,
    cache_write_tokens: u64,
) -> (String, String, f64) {
    let p = lookup_price(raw_model);
    let usd = (input_tokens as f64 * p.input
        + output_tokens as f64 * p.output
        + cached_tokens as f64 * p.cached
        + cache_write_tokens as f64 * p.cache_write)
        / 1_000_000.0;
    let safe = if usd.is_finite() && usd > 0.0 { usd } else { 0.0 };
    (p.key, p.display_name, safe)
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
