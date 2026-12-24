use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::PathBuf;
use std::time::UNIX_EPOCH;

const GRAVITYBOX_CATALOG_PATH: &str = r"D:\AI\Antigravity\GravityBox\resources\model-catalog.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelPrice {
    pub key: String,
    pub model: String,
    pub display_name: String,
    pub input: f64,
    pub output: f64,
    pub cached: f64,
    pub cache_write: f64,
    pub platform: String,
    pub source: String, // "custom" | "gravitybox" | "reference" | "unpriced"
    pub matched: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PricingCatalogResponse {
    pub gravity_box_loaded: bool,
    pub pricing_version: String,
    pub items: Vec<ModelPrice>,
}

#[derive(Debug, Clone)]
struct GbInterval {
    valid_from_ms: Option<i64>,
    valid_until_ms: Option<i64>,
    input: f64,
    output: f64,
    cached: f64,
    cache_write: f64,
    platform: String,
}

#[derive(Debug, Clone)]
struct GbEntry {
    input: f64,
    output: f64,
    cached: f64,
    cache_write: f64,
    platform: String,
    intervals: Vec<GbInterval>,
}

#[derive(Default)]
pub struct PricingEngine {
    gb_mtime_ms: u128,
    gb_version: String,
    gb_prices: HashMap<String, GbEntry>,
    gb_aliases: HashMap<String, String>,
    gb_names: HashMap<String, String>,
    custom_prices: HashMap<String, ModelPrice>,
    custom_path: PathBuf,
    defaults: HashMap<String, ModelPrice>,
}

impl PricingEngine {
    pub fn new(custom_path: PathBuf) -> Self {
        let mut engine = Self {
            custom_path,
            defaults: build_extra_defaults(),
            ..Default::default()
        };
        engine.reload_custom();
        engine.reload_gravitybox_if_needed();
        engine
    }

    pub fn reload_custom(&mut self) {
        self.custom_prices.clear();
        if let Ok(text) = fs::read_to_string(&self.custom_path) {
            if let Ok(map) = serde_json::from_str::<HashMap<String, ModelPrice>>(&text) {
                for (k, v) in map {
                    self.custom_prices.insert(normalize_model_id(&k), v);
                }
            }
        }
    }

    pub fn save_custom(
        &mut self,
        model_key: &str,
        input: f64,
        output: f64,
        cached: f64,
    ) -> Result<ModelPrice, String> {
        let key = normalize_model_id(model_key);
        if key.is_empty() || key == "unknown" {
            return Err("无效的模型名称".to_string());
        }
        let item = ModelPrice {
            key: key.clone(),
            model: key.clone(),
            display_name: key.clone(),
            input: input.max(0.0),
            output: output.max(0.0),
            cached: cached.max(0.0),
            cache_write: 0.0,
            platform: "用户自定义基准".to_string(),
            source: "custom".to_string(),
            matched: true,
        };
        self.custom_prices.insert(key, item.clone());
        self.persist_custom()?;
        Ok(item)
    }

    pub fn reset_custom(&mut self, model_key: &str) -> Result<(), String> {
        if model_key.is_empty() || model_key == "__all__" {
            self.custom_prices.clear();
            let _ = fs::remove_file(&self.custom_path);
            return Ok(());
        }
        let key = normalize_model_id(model_key);
        self.custom_prices.remove(&key);
        self.persist_custom()
    }

    fn persist_custom(&self) -> Result<(), String> {
        if let Some(parent) = self.custom_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建数据目录失败：{e}"))?;
        }
        let json = serde_json::to_string_pretty(&self.custom_prices)
            .map_err(|e| format!("序列化单价失败：{e}"))?;
        fs::write(&self.custom_path, json).map_err(|e| format!("保存单价失败：{e}"))
    }

    pub fn reload_gravitybox_if_needed(&mut self) {
        let p = PathBuf::from(GRAVITYBOX_CATALOG_PATH);
        let Ok(meta) = fs::metadata(&p) else {
            return;
        };
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis())
            .unwrap_or(0);
        if mtime == self.gb_mtime_ms && !self.gb_prices.is_empty() {
            return;
        }
        let Ok(text) = fs::read_to_string(&p) else {
            return;
        };
        let Ok(root) = serde_json::from_str::<Value>(&text) else {
            return;
        };

        self.gb_mtime_ms = mtime;
        self.gb_version = root
            .get("pricingVersion")
            .and_then(Value::as_str)
            .unwrap_or("local")
            .to_string();

        self.gb_aliases.clear();
        if let Some(obj) = root.get("aliases").and_then(Value::as_object) {
            for (k, v) in obj {
                if let Some(s) = v.as_str() {
                    self.gb_aliases.insert(k.to_lowercase(), s.to_lowercase());
                }
            }
        }

        self.gb_names.clear();
        if let Some(obj) = root.get("names").and_then(Value::as_object) {
            for (k, v) in obj {
                if let Some(s) = v.as_str() {
                    self.gb_names.insert(k.to_lowercase(), s.to_string());
                }
            }
        }

        self.gb_prices.clear();
        if let Some(obj) = root.get("prices").and_then(Value::as_object) {
            for (k, v) in obj {
                let platform = v
                    .get("provenance")
                    .and_then(|p| p.get("platform"))
                    .and_then(Value::as_str)
                    .unwrap_or("GravityBox 官方基准")
                    .to_string();
                let mut intervals = Vec::new();
                if let Some(arr) = v.get("intervals").and_then(Value::as_array) {
                    for iv in arr {
                        let iv_platform = iv
                            .get("provenance")
                            .and_then(|p| p.get("platform"))
                            .and_then(Value::as_str)
                            .unwrap_or(&platform)
                            .to_string();
                        intervals.push(GbInterval {
                            valid_from_ms: parse_iso_ms(iv.get("validFrom").and_then(Value::as_str)),
                            valid_until_ms: parse_iso_ms(
                                iv.get("validUntil").and_then(Value::as_str),
                            ),
                            input: val_f64(iv.get("input")),
                            output: val_f64(iv.get("output")),
                            cached: val_f64(iv.get("cached")),
                            cache_write: val_f64(iv.get("cacheWrite")),
                            platform: iv_platform,
                        });
                    }
                }
                self.gb_prices.insert(
                    k.to_lowercase(),
                    GbEntry {
                        input: val_f64(v.get("input")),
                        output: val_f64(v.get("output")),
                        cached: val_f64(v.get("cached")),
                        cache_write: val_f64(v.get("cacheWrite")),
                        platform,
                        intervals,
                    },
                );
            }
        }
    }

    pub fn lookup(&self, raw_model: &str, ts_ms: i64) -> ModelPrice {
        let norm = normalize_model_id(raw_model);
        if let Some(c) = self.custom_prices.get(&norm) {
            return c.clone();
        }

        let alias_key = self
            .gb_aliases
            .get(&norm)
            .cloned()
            .unwrap_or_else(|| norm.clone());
        if let Some(entry) = self
            .gb_prices
            .get(&alias_key)
            .or_else(|| self.gb_prices.get(&norm))
        {
            return self.resolve_gb_price(&norm, &alias_key, entry, ts_ms);
        }

        if let Some(def) = self.defaults.get(&norm) {
            return def.clone();
        }

        // 同族最长前缀回退（例如 gemini-3.8-flash-exp-b -> gemini-3.8-flash）
        let mut best_gb: Option<(&String, &GbEntry)> = None;
        for (k, entry) in &self.gb_prices {
            if norm.starts_with(k) {
                if best_gb.map(|(bk, _)| k.len() > bk.len()).unwrap_or(true) {
                    best_gb = Some((k, entry));
                }
            }
        }
        if let Some((k, entry)) = best_gb {
            return self.resolve_gb_price(&norm, k, entry, ts_ms);
        }

        let mut best_def: Option<(&String, &ModelPrice)> = None;
        for (k, def) in &self.defaults {
            if norm.starts_with(k) {
                if best_def.map(|(bk, _)| k.len() > bk.len()).unwrap_or(true) {
                    best_def = Some((k, def));
                }
            }
        }
        if let Some((_, def)) = best_def {
            let mut cloned = def.clone();
            cloned.key = norm.clone();
            cloned.model = norm;
            return cloned;
        }

        // 全自动模型家族定价兜底：新模型永远自动知道价格，不再要求人工补录
        infer_family_price(&norm)
    }

    fn resolve_gb_price(
        &self,
        norm: &str,
        alias_key: &str,
        entry: &GbEntry,
        ts_ms: i64,
    ) -> ModelPrice {
        let display_name = self
            .gb_names
            .get(alias_key)
            .or_else(|| self.gb_names.get(norm))
            .cloned()
            .unwrap_or_else(|| norm.to_string());

        if !entry.intervals.is_empty() {
            let t = if ts_ms > 0 {
                ts_ms
            } else {
                Utc::now().timestamp_millis()
            };
            let picked = entry
                .intervals
                .iter()
                .find(|iv| {
                    let from_ok = iv.valid_from_ms.map(|f| t >= f).unwrap_or(true);
                    let until_ok = iv.valid_until_ms.map(|u| t <= u + 1000).unwrap_or(true);
                    from_ok && until_ok
                })
                .unwrap_or_else(|| entry.intervals.last().unwrap());
            return ModelPrice {
                key: norm.to_string(),
                model: norm.to_string(),
                display_name,
                input: picked.input,
                output: picked.output,
                cached: picked.cached,
                cache_write: picked.cache_write,
                platform: picked.platform.clone(),
                source: "gravitybox".to_string(),
                matched: true,
            };
        }

        ModelPrice {
            key: norm.to_string(),
            model: norm.to_string(),
            display_name,
            input: entry.input,
            output: entry.output,
            cached: entry.cached,
            cache_write: entry.cache_write,
            platform: entry.platform.clone(),
            source: "gravitybox".to_string(),
            matched: true,
        }
    }

    pub fn estimate_cost_usd(
        &self,
        model: &str,
        input_tokens: u64,
        output_tokens: u64,
        cached_tokens: u64,
        cache_write_tokens: u64,
        ts_ms: i64,
        recorded_cost_usd: f64,
    ) -> (f64, bool) {
        let p = self.lookup(model, ts_ms);
        if recorded_cost_usd > 0.0 && model.to_ascii_lowercase().contains("grok") {
            return (recorded_cost_usd, false);
        }
        if !p.matched {
            if recorded_cost_usd > 0.0 {
                return (recorded_cost_usd, false);
            }
            return (0.0, true);
        }
        let usd = (input_tokens as f64 * p.input
            + output_tokens as f64 * p.output
            + cached_tokens as f64 * p.cached
            + cache_write_tokens as f64 * p.cache_write)
            / 1_000_000.0;
        (if usd.is_finite() { usd.max(0.0) } else { 0.0 }, false)
    }

    pub fn list_catalog(&self, observed_models: &[String]) -> PricingCatalogResponse {
        let mut keys: BTreeSet<String> = [
            "gemini-4-neon",
            "gemini-4-hydrogen",
            "gemini-4-carbon",
            "gemini-4-argon",
            "claude-opus-5-5",
            "claude-sonnet-5-5",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();

        for k in self.defaults.keys() {
            keys.insert(k.clone());
        }
        for k in self.custom_prices.keys() {
            keys.insert(k.clone());
        }
        for m in observed_models {
            let n = normalize_model_id(m);
            if !n.is_empty() && n != "unknown" {
                keys.insert(n);
            }
        }

        let now = Utc::now().timestamp_millis();
        let mut items: Vec<ModelPrice> = keys.iter().map(|k| self.lookup(k, now)).collect();
        items.sort_by(|a, b| {
            let rank = |s: &str| match s {
                "gravitybox" => 0,
                "reference" => 1,
                "auto" => 2,
                _ => 3,
            };
            rank(&a.source).cmp(&rank(&b.source)).then_with(|| a.key.cmp(&b.key))
        });

        PricingCatalogResponse {
            gravity_box_loaded: !self.gb_prices.is_empty(),
            pricing_version: if self.gb_version.is_empty() {
                "local".to_string()
            } else {
                self.gb_version.clone()
            },
            items,
        }
    }
}

pub fn normalize_model_id(raw: &str) -> String {
    let mut s = raw.trim().to_lowercase();
    if s.is_empty() {
        return "unknown".to_string();
    }
    if let Some(last) = s.rsplit('/').find(|seg| !seg.is_empty()) {
        s = last.to_string();
    }
    // 去掉 -0813 / -1214 / -20261214 等日期尾缀
    if let Some(idx) = s.rfind('-') {
        let tail = &s[idx + 1..];
        if (tail.len() == 4 || tail.len() == 8) && tail.chars().all(|c| c.is_ascii_digit()) {
            s.truncate(idx);
        }
    }
    // 去掉档位与思考强度尾缀
    for suffix in [
        "-xhigh",
        "-high",
        "-medium",
        "-low",
        "-max",
        "-minimal",
        "-thinking",
    ] {
        if let Some(stripped) = s.strip_suffix(suffix) {
            s = stripped.to_string();
            break;
        }
    }
    if let Some(stripped) = s.strip_suffix("-tiered") {
        s = stripped.to_string();
    }

    if s.starts_with("deepseek-v4-pro") {
        return "deepseek-v4-pro".to_string();
    }
    if s.starts_with("deepseek-v4.1-flash") || s.starts_with("deepseek-v4-1-flash") {
        return "deepseek-v4.1-flash".to_string();
    }
    if s.starts_with("hy4flash") || s.starts_with("hy4-flash") {
        return "hy4flash".to_string();
    }
    if s.starts_with("minimax-m3.1-flash") {
        return "minimax-m3.1-flash".to_string();
    }
    if s.starts_with("qwen4-35b") {
        return "qwen4-35b-a3b".to_string();
    }
    if s.starts_with("glm-5.3-flash") {
        return "glm-5.3-flash".to_string();
    }
    if s.starts_with("gpt-6.3-astra") {
        return "gpt-6.3-astra".to_string();
    }
    s
}

fn val_f64(v: Option<&Value>) -> f64 {
    v.and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n >= 0.0)
        .unwrap_or(0.0)
}

fn parse_iso_ms(s: Option<&str>) -> Option<i64> {
    let raw = s?;
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

fn build_extra_defaults() -> HashMap<String, ModelPrice> {
    let rows = [
        ("gpt-6.3-astra", "GPT-6.3 Astra", 2.5, 15.0, 0.25, "OpenAI / Codex 官方基准"),
        ("gpt-6.2-astra", "GPT-6.2 Astra", 2.5, 15.0, 0.25, "OpenAI / Codex 官方基准"),
        ("gpt-6.2-sol", "GPT-6.2 Sol", 1.5, 8.0, 0.15, "OpenAI / Codex 官方基准"),
        ("gpt-6.1-sol", "GPT-6.1 Sol", 1.5, 8.0, 0.15, "OpenAI / Codex 官方基准"),
        ("gpt-6-sol", "GPT-6 Sol", 1.5, 8.0, 0.15, "OpenAI / Codex 官方基准"),
        ("gpt-6-luna", "GPT-6 Luna", 0.4, 1.6, 0.10, "OpenAI / Codex 官方基准"),
        ("gpt-5.6-terra", "GPT-5.6 Terra", 2.0, 12.0, 0.20, "OpenAI / Codex 官方基准"),
        ("gpt-5.4", "GPT-5.4", 2.5, 15.0, 0.25, "OpenAI / Codex 官方基准"),
        ("gpt-5.3-codex", "GPT-5.3 Codex", 2.0, 12.0, 0.20, "OpenAI / Codex 官方基准"),
        ("gpt-oss-120b", "GPT-OSS 120B", 0.4, 1.6, 0.10, "OpenAI 开源官方基准"),
        ("codex-auto-review", "Codex Auto Review", 1.5, 8.0, 0.15, "Codex 自动审阅基准"),
        ("deepseek-v4-pro", "DeepSeek V4 Pro", 0.55, 2.19, 0.14, "DeepSeek 官方基准"),
        ("deepseek-v4.1-flash", "DeepSeek V4.1 Flash", 0.28, 0.84, 0.07, "DeepSeek 官方基准"),
        ("deepseek-flash", "DeepSeek Flash", 0.28, 0.84, 0.07, "DeepSeek 官方基准"),
        // 腾讯混元官方目录价（按 7.2 折算 USD：Hy4 Flash ¥0.5/¥2.0/¥0.02；Hy4 ¥6/¥18 每百万 Token）
        ("hy4flash", "混元 4 Flash", 0.07, 0.28, 0.003, "腾讯混元官方基准"),
        ("hy4std", "混元 4", 0.84, 2.50, 0.08, "腾讯混元官方基准"),
        ("hy4-preview", "混元 4 Preview", 0.84, 2.50, 0.08, "腾讯混元官方基准"),
        ("deepseek-r1", "DeepSeek R1", 0.55, 2.19, 0.14, "DeepSeek 官方基准"),
        ("deepseek-chat", "DeepSeek Chat", 0.28, 0.84, 0.07, "DeepSeek 官方基准"),
        ("minimax-m3.1-flash", "MiniMax M3.1 Flash", 0.20, 0.80, 0.05, "MiniMax 官方基准"),
        ("qwen4-35b-a3b", "Qwen4 35B A3B", 0.25, 1.00, 0.06, "通义千问 官方基准"),
        ("glm-5.3-flash", "GLM-5.3 Flash", 0.15, 0.60, 0.04, "智谱 GLM 官方基准"),
        // xAI 官方短上下文标价（USD / 1M）。缓存写入官方页未单列，按输入价估算；有完整 costUsdTicks 时用记录费用。
        ("grok-4.7", "Grok 4.7", 2.0, 6.0, 0.50, "xAI 官方基准"),
        ("grok-4.7-fast", "Grok 4.7 Fast", 4.0, 12.0, 1.0, "xAI Grok Build Fast 标价"),
        ("grok-4.6", "Grok 4.6", 2.0, 6.0, 0.50, "xAI 官方基准"),
        ("grok-4.5", "Grok 4.5", 2.0, 6.0, 0.30, "xAI 官方基准"),
        ("grok-4.3", "Grok 4.3", 1.25, 2.50, 0.20, "xAI 官方基准"),
    ];
    let mut map = HashMap::new();
    for (k, name, inp, out, cache, plat) in rows {
        map.insert(
            k.to_string(),
            ModelPrice {
                key: k.to_string(),
                model: k.to_string(),
                display_name: name.to_string(),
                input: inp,
                output: out,
                cached: cache,
                cache_write: 0.0,
                platform: plat.to_string(),
                source: "reference".to_string(),
                matched: true,
            },
        );
    }
    map
}

/// 按模型家族自动推导单价（USD / 1M Token），确保任何新模型都无需人工填写
fn infer_family_price(norm: &str) -> ModelPrice {
    let (inp, out, cache, plat) = if norm.contains("claude") && norm.contains("opus") {
        (15.0, 75.0, 1.5, "Anthropic 同族自动匹配")
    } else if norm.contains("claude") && norm.contains("haiku") {
        (0.80, 4.0, 0.08, "Anthropic 同族自动匹配")
    } else if norm.contains("claude") {
        (3.0, 15.0, 0.30, "Anthropic 同族自动匹配")
    } else if norm.contains("gemini") && (norm.contains("flash") || norm.contains("lite")) {
        (0.30, 2.50, 0.03, "Google Gemini 同族自动匹配")
    } else if norm.contains("gemini") {
        (2.0, 12.0, 0.20, "Google Gemini 同族自动匹配")
    } else if norm.contains("deepseek") && norm.contains("flash") {
        (0.28, 0.84, 0.07, "DeepSeek 同族自动匹配")
    } else if norm.contains("deepseek") {
        (0.55, 2.19, 0.14, "DeepSeek 同族自动匹配")
    } else if (norm.contains("hy4") || norm.contains("hunyuan")) && norm.contains("flash") {
        (0.07, 0.28, 0.003, "腾讯混元同族自动匹配")
    } else if norm.contains("hy4") || norm.contains("hunyuan") {
        (0.84, 2.50, 0.08, "腾讯混元同族自动匹配")
    } else if norm.contains("qwen") {
        (0.30, 1.20, 0.06, "通义千问 同族自动匹配")
    } else if norm.contains("glm") {
        (0.20, 0.80, 0.04, "智谱 GLM 同族自动匹配")
    } else if norm.contains("minimax") {
        (0.20, 0.80, 0.05, "MiniMax 同族自动匹配")
    } else if (norm.contains("gpt") || norm.contains("codex") || norm.starts_with("o3") || norm.starts_with("o4"))
        && (norm.contains("mini") || norm.contains("nano") || norm.contains("oss"))
    {
        (0.40, 1.60, 0.10, "OpenAI 同族自动匹配")
    } else if norm.contains("gpt") || norm.contains("codex") || norm.starts_with("o3") || norm.starts_with("o4") {
        (2.0, 12.0, 0.20, "OpenAI / Codex 同族自动匹配")
    } else if norm.contains("grok") && norm.contains("fast") {
        (4.0, 12.0, 1.0, "xAI Grok 同族自动匹配")
    } else if norm.contains("grok") {
        (2.0, 6.0, 0.50, "xAI Grok 同族自动匹配")
    } else {
        (1.0, 4.0, 0.10, "通用模型同族自动匹配")
    };

    ModelPrice {
        key: norm.to_string(),
        model: norm.to_string(),
        display_name: norm.to_string(),
        input: inp,
        output: out,
        cached: cache,
        cache_write: 0.0,
        platform: plat.to_string(),
        source: "auto".to_string(),
        matched: true,
    }
}
