// Grok Build 本地用量：只读 ~/.grok（或 GROK_HOME）下各会话的 usage.json 与 summary.json 元数据。
// 不读取 auth.json、chat_history.jsonl、updates.jsonl，也不保留标题、提示词、代码或工作目录。

use chrono::{DateTime, Local, TimeZone};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const COST_TICKS_PER_USD: f64 = 10_000_000_000.0;

#[derive(Debug, Clone)]
pub struct GrokTurn {
    pub session_id: String,
    pub turn_number: u32,
    pub ts_ms: i64,
    pub model: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub cache_write_tokens: u64,
    pub total_tokens: u64,
    pub recorded_cost_usd: f64,
    pub request_count: u64,
}

#[derive(Debug, Clone)]
struct SessionMeta {
    session_id: String,
    session_kind: String,
    parent_session_id: String,
    created_ms: i64,
    current_model_id: String,
}

#[derive(Debug, Clone)]
struct RawBuckets {
    input_tokens: u64,
    output_tokens: u64,
    cached_read_tokens: u64,
    cache_creation_tokens: u64,
    total_tokens: u64,
    model_calls: u64,
    cost_usd_ticks: Option<i64>,
    cost_is_partial: bool,
    usage_is_incomplete: bool,
    primary_model_id: String,
    model_usage: Vec<(String, RawBuckets)>,
}

#[derive(Debug, Clone)]
struct ParsedTurn {
    turn_number: u32,
    ended_at: String,
    ts_ms: i64,
    buckets: RawBuckets,
}

#[derive(Debug, Clone)]
struct CachedUsage {
    stamp: String,
    turns: Vec<ParsedTurn>,
}

pub struct GrokScanner {
    usage_cache: HashMap<PathBuf, CachedUsage>,
}

impl GrokScanner {
    pub fn new() -> Self {
        Self {
            usage_cache: HashMap::new(),
        }
    }

    pub fn scan(&mut self, grok_home: &Path) -> (Vec<GrokTurn>, usize) {
        let mut sessions: Vec<SessionFiles> = Vec::new();
        collect_session_dirs(&grok_home.join("sessions"), &mut sessions);
        collect_agent_host_sessions(&grok_home.join("agent-host").join("sessions"), &mut sessions);

        let mut active: HashSet<PathBuf> = HashSet::new();
        let mut loaded: Vec<(bool, LoadedSession)> = Vec::new();

        for files in sessions {
            let prefer = files.prefer;
            let meta = read_summary(&files.summary_path, &files.fallback_id);
            let Some(usage_path) = files.usage_path else {
                continue;
            };
            let stamp = file_stamp(&usage_path);
            if stamp.is_empty() {
                continue;
            }
            active.insert(usage_path.clone());
            let turns = if let Some(cached) = self.usage_cache.get(&usage_path) {
                if cached.stamp == stamp {
                    cached.turns.clone()
                } else {
                    let parsed = parse_usage_file(&usage_path);
                    self.usage_cache.insert(
                        usage_path.clone(),
                        CachedUsage {
                            stamp,
                            turns: parsed.clone(),
                        },
                    );
                    parsed
                }
            } else {
                let parsed = parse_usage_file(&usage_path);
                self.usage_cache.insert(
                    usage_path.clone(),
                    CachedUsage {
                        stamp,
                        turns: parsed.clone(),
                    },
                );
                parsed
            };
            loaded.push((prefer, LoadedSession { meta, turns }));
        }
        self.usage_cache.retain(|k, _| active.contains(k));

        // 同一 session 可能同时出现在 sessions/ 与 agent-host/sessions/。后台用量账本优先。
        let mut by_id: HashMap<String, (bool, LoadedSession)> = HashMap::new();
        for (prefer, sess) in loaded {
            let id = sess.meta.session_id.clone();
            if id.is_empty() {
                continue;
            }
            match by_id.get(&id) {
                Some((kept_prefer, _)) if *kept_prefer || !prefer => {}
                _ => {
                    by_id.insert(id, (prefer, sess));
                }
            }
        }

        let mut out = Vec::new();
        let mut seen_fp: HashSet<String> = HashSet::new();
        let mut ordered: Vec<LoadedSession> = by_id.into_values().map(|(_, sess)| sess).collect();
        ordered.sort_by(|a, b| {
            a.meta
                .created_ms
                .cmp(&b.meta.created_ms)
                .then_with(|| a.meta.session_id.cmp(&b.meta.session_id))
        });

        let usage_ids: HashSet<String> = ordered.iter().map(|s| s.meta.session_id.clone()).collect();
        let scanned = ordered.len();
        for sess in ordered {
            let kind = sess.meta.session_kind.to_ascii_lowercase();
            // 子代理用量已汇总进父会话 usage.json，父会话用量仍在时不再重复计入。
            if kind.starts_with("subagent")
                && !sess.meta.parent_session_id.is_empty()
                && usage_ids.contains(&sess.meta.parent_session_id)
            {
                continue;
            }
            let parent_present = !sess.meta.parent_session_id.is_empty()
                && usage_ids.contains(&sess.meta.parent_session_id);
            for turn in &sess.turns {
                if parent_present && sess.meta.created_ms > 0 && turn.ts_ms > 0 && turn.ts_ms < sess.meta.created_ms
                {
                    continue;
                }
                let fp = format!(
                    "{}:{}:{}:{}:{}",
                    turn.ended_at,
                    turn.buckets.input_tokens,
                    turn.buckets.output_tokens,
                    turn.buckets.cached_read_tokens,
                    turn.buckets.cache_creation_tokens
                );
                if !seen_fp.insert(fp) {
                    continue;
                }
                out.extend(expand_turn(&sess.meta, turn));
            }
        }
        (out, scanned)
    }
}

struct SessionFiles {
    fallback_id: String,
    summary_path: PathBuf,
    usage_path: Option<PathBuf>,
    prefer: bool,
}

struct LoadedSession {
    meta: SessionMeta,
    turns: Vec<ParsedTurn>,
}

pub fn resolve_grok_home(home_dir: &Path) -> PathBuf {
    if let Ok(raw) = std::env::var("GROK_HOME") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    home_dir.join(".grok")
}

/// 把 Grok 记录的 Token 桶拆成互不重叠的未缓存输入、缓存读取、缓存写入和输出。
/// usage.json 的 inputTokens 来自 Responses 用量：缓存命中是输入的子集，且 totalTokens = input + output。
/// 若缓存桶大于输入，或合计等于各桶相加，则按互不重叠的桶处理，不改写记录值。
pub fn split_token_buckets(
    input_tokens: u64,
    output_tokens: u64,
    cached_read_tokens: u64,
    cache_creation_tokens: u64,
    total_tokens: u64,
) -> (u64, u64, u64, u64, u64) {
    let cache_sum = cached_read_tokens.saturating_add(cache_creation_tokens);
    let disjoint_sum = input_tokens
        .saturating_add(cached_read_tokens)
        .saturating_add(cache_creation_tokens)
        .saturating_add(output_tokens);
    let inclusive_sum = input_tokens.saturating_add(output_tokens);
    let disjoint = cache_sum > input_tokens
        || (total_tokens > 0 && total_tokens == disjoint_sum && total_tokens != inclusive_sum);
    let (uncached, cached, written) = if disjoint {
        (input_tokens, cached_read_tokens, cache_creation_tokens)
    } else {
        (
            input_tokens.saturating_sub(cache_sum),
            cached_read_tokens,
            cache_creation_tokens,
        )
    };
    let total = uncached
        .saturating_add(cached)
        .saturating_add(written)
        .saturating_add(output_tokens);
    (uncached, output_tokens, cached, written, total)
}

fn expand_turn(meta: &SessionMeta, turn: &ParsedTurn) -> Vec<GrokTurn> {
    let fallback_model = if !turn.buckets.primary_model_id.is_empty() {
        turn.buckets.primary_model_id.clone()
    } else if !meta.current_model_id.is_empty() {
        meta.current_model_id.clone()
    } else {
        "grok".to_string()
    };

    let model_rows = &turn.buckets.model_usage;
    let use_models = model_rows.len() > 1 && model_rows_match_parent(&turn.buckets);
    if use_models {
        let mut rows = Vec::new();
        for (idx, (model, buckets)) in model_rows.iter().enumerate() {
            if let Some(row) = buckets_to_turn(
                meta,
                turn,
                if model.is_empty() {
                    fallback_model.as_str()
                } else {
                    model.as_str()
                },
                buckets,
                idx as u32,
            ) {
                rows.push(row);
            }
        }
        if !rows.is_empty() {
            return rows;
        }
    }

    buckets_to_turn(meta, turn, &fallback_model, &turn.buckets, 0)
        .into_iter()
        .collect()
}

fn model_rows_match_parent(parent: &RawBuckets) -> bool {
    let mut input = 0u64;
    let mut output = 0u64;
    let mut cached = 0u64;
    let mut written = 0u64;
    for (_, row) in &parent.model_usage {
        input = input.saturating_add(row.input_tokens);
        output = output.saturating_add(row.output_tokens);
        cached = cached.saturating_add(row.cached_read_tokens);
        written = written.saturating_add(row.cache_creation_tokens);
    }
    input == parent.input_tokens
        && output == parent.output_tokens
        && cached == parent.cached_read_tokens
        && written == parent.cache_creation_tokens
}

fn buckets_to_turn(
    meta: &SessionMeta,
    turn: &ParsedTurn,
    model: &str,
    buckets: &RawBuckets,
    model_index: u32,
) -> Option<GrokTurn> {
    let (input, output, cached, written, total) = split_token_buckets(
        buckets.input_tokens,
        buckets.output_tokens,
        buckets.cached_read_tokens,
        buckets.cache_creation_tokens,
        buckets.total_tokens,
    );
    if total == 0 || turn.ts_ms <= 0 {
        return None;
    }
    let recorded = recorded_cost_usd(buckets);
    Some(GrokTurn {
        session_id: meta.session_id.clone(),
        turn_number: turn.turn_number.saturating_mul(100).saturating_add(model_index),
        ts_ms: turn.ts_ms,
        model: model.to_string(),
        input_tokens: input,
        output_tokens: output,
        cached_tokens: cached,
        cache_write_tokens: written,
        total_tokens: total,
        recorded_cost_usd: recorded,
        request_count: buckets.model_calls.max(1),
    })
}

fn recorded_cost_usd(buckets: &RawBuckets) -> f64 {
    if buckets.cost_is_partial || buckets.usage_is_incomplete {
        return 0.0;
    }
    match buckets.cost_usd_ticks {
        Some(ticks) if ticks > 0 => {
            let usd = ticks as f64 / COST_TICKS_PER_USD;
            if usd.is_finite() { usd } else { 0.0 }
        }
        _ => 0.0,
    }
}

fn parse_usage_file(path: &Path) -> Vec<ParsedTurn> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(root) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    let Some(turns) = root.get("turns").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (idx, turn) in turns.iter().enumerate() {
        let ended_at = turn
            .get("endedAt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let ts_ms = parse_rfc3339_ms(&ended_at);
        if ts_ms <= 0 {
            continue;
        }
        let turn_number = turn
            .get("turnNumber")
            .and_then(Value::as_u64)
            .unwrap_or((idx as u64) + 1) as u32;
        out.push(ParsedTurn {
            turn_number,
            ended_at,
            ts_ms,
            buckets: read_buckets(turn),
        });
    }
    out
}

fn read_buckets(v: &Value) -> RawBuckets {
    let mut model_usage = Vec::new();
    if let Some(map) = v.get("modelUsage").and_then(Value::as_object) {
        for (model, row) in map {
            model_usage.push((model.clone(), read_buckets_shallow(row)));
        }
    }
    let mut buckets = read_buckets_shallow(v);
    buckets.model_usage = model_usage;
    buckets
}

fn read_buckets_shallow(v: &Value) -> RawBuckets {
    RawBuckets {
        input_tokens: u64_field(v, "inputTokens"),
        output_tokens: u64_field(v, "outputTokens"),
        cached_read_tokens: u64_field(v, "cachedReadTokens"),
        cache_creation_tokens: u64_field(v, "cacheCreationTokens"),
        total_tokens: u64_field(v, "totalTokens"),
        model_calls: u64_field(v, "modelCalls"),
        cost_usd_ticks: v.get("costUsdTicks").and_then(Value::as_i64),
        cost_is_partial: v
            .get("costIsPartial")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        usage_is_incomplete: v
            .get("usageIsIncomplete")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        primary_model_id: v
            .get("primaryModelId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        model_usage: Vec::new(),
    }
}

fn read_summary(path: &Path, fallback_id: &str) -> SessionMeta {
    let mut meta = SessionMeta {
        session_id: fallback_id.to_string(),
        session_kind: String::new(),
        parent_session_id: String::new(),
        created_ms: 0,
        current_model_id: String::new(),
    };
    let Ok(text) = fs::read_to_string(path) else {
        return meta;
    };
    let Ok(root) = serde_json::from_str::<Value>(&text) else {
        return meta;
    };
    if let Some(id) = root
        .get("info")
        .and_then(|info| info.get("id"))
        .and_then(Value::as_str)
    {
        if !id.is_empty() {
            meta.session_id = id.to_string();
        }
    }
    meta.session_kind = root
        .get("session_kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    meta.parent_session_id = root
        .get("parent_session_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    meta.current_model_id = root
        .get("current_model_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if let Some(created) = root.get("created_at").and_then(Value::as_str) {
        meta.created_ms = parse_rfc3339_ms(created);
    }
    meta
}

fn collect_session_dirs(sessions_root: &Path, out: &mut Vec<SessionFiles>) {
    let Ok(groups) = fs::read_dir(sessions_root) else {
        return;
    };
    for group in groups.flatten() {
        let group_path = group.path();
        if !group_path.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(&group_path) else {
            continue;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let usage = dir.join("usage.json");
            out.push(SessionFiles {
                fallback_id: entry.file_name().to_string_lossy().to_string(),
                summary_path: dir.join("summary.json"),
                usage_path: usage.is_file().then_some(usage),
                prefer: false,
            });
        }
    }
}

fn collect_agent_host_sessions(root: &Path, out: &mut Vec<SessionFiles>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let usage = dir.join("usage.json");
        if !usage.is_file() {
            continue;
        }
        out.push(SessionFiles {
            fallback_id: entry.file_name().to_string_lossy().to_string(),
            summary_path: dir.join("summary.json"),
            usage_path: Some(usage),
            prefer: true,
        });
    }
}

fn file_stamp(path: &Path) -> String {
    let Ok(meta) = fs::metadata(path) else {
        return String::new();
    };
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("{}:{mtime}", meta.len())
}

fn parse_rfc3339_ms(raw: &str) -> i64 {
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.timestamp_millis())
        .unwrap_or(0)
}

fn u64_field(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

#[allow(dead_code)]
pub fn local_date_key(ts_ms: i64) -> String {
    Local
        .timestamp_millis_opt(ts_ms)
        .single()
        .map(|dt| dt.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn inclusive_cache_is_split_out_of_input() {
        let (input, output, cached, written, total) =
            split_token_buckets(1500, 200, 1000, 0, 1700);
        assert_eq!(input, 500);
        assert_eq!(output, 200);
        assert_eq!(cached, 1000);
        assert_eq!(written, 0);
        assert_eq!(total, 1700);
    }

    #[test]
    fn disjoint_buckets_keep_recorded_input() {
        let (input, output, cached, written, total) =
            split_token_buckets(7210, 1893, 41000, 0, 50103);
        assert_eq!(input, 7210);
        assert_eq!(output, 1893);
        assert_eq!(cached, 41000);
        assert_eq!(written, 0);
        assert_eq!(total, 50103);
    }

    #[test]
    fn partial_cost_is_not_treated_as_a_bill() {
        let buckets = RawBuckets {
            input_tokens: 10,
            output_tokens: 2,
            cached_read_tokens: 0,
            cache_creation_tokens: 0,
            total_tokens: 12,
            model_calls: 1,
            cost_usd_ticks: Some(50_000_000),
            cost_is_partial: true,
            usage_is_incomplete: false,
            primary_model_id: "grok-4.7".into(),
            model_usage: Vec::new(),
        };
        assert_eq!(recorded_cost_usd(&buckets), 0.0);
    }

    #[test]
    fn complete_cost_ticks_convert_to_usd() {
        let buckets = RawBuckets {
            input_tokens: 10,
            output_tokens: 2,
            cached_read_tokens: 0,
            cache_creation_tokens: 0,
            total_tokens: 12,
            model_calls: 1,
            cost_usd_ticks: Some(126_890_500),
            cost_is_partial: false,
            usage_is_incomplete: false,
            primary_model_id: "grok-4.7".into(),
            model_usage: Vec::new(),
        };
        let usd = recorded_cost_usd(&buckets);
        assert!((usd - 0.01268905).abs() < 1e-12);
    }

    #[test]
    fn scan_reads_usage_and_skips_fork_copy_and_subagent() {
        let root = std::env::temp_dir().join(format!(
            "yuke-grok-scan-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let parent = root
            .join("sessions")
            .join("proj")
            .join("sess-parent");
        let fork = root.join("sessions").join("proj").join("sess-fork");
        let child = root.join("sessions").join("proj").join("sess-child");
        fs::create_dir_all(&parent).unwrap();
        fs::create_dir_all(&fork).unwrap();
        fs::create_dir_all(&child).unwrap();

        fs::write(
            parent.join("summary.json"),
            r#"{"info":{"id":"sess-parent","cwd":"C:\\secret\\proj"},"created_at":"2026-12-20T01:00:00Z","current_model_id":"grok-4.7","generated_title":"do not keep"}"#,
        )
        .unwrap();
        fs::write(
            parent.join("usage.json"),
            r#"{
              "sessionId":"sess-parent",
              "turns":[{
                "turnNumber":1,
                "endedAt":"2026-12-20T02:00:00Z",
                "inputTokens":1500,
                "outputTokens":200,
                "cachedReadTokens":1000,
                "cacheCreationTokens":0,
                "totalTokens":1700,
                "modelCalls":2,
                "primaryModelId":"grok-4.7",
                "costUsdTicks":200000000,
                "costIsPartial":false,
                "usageIsIncomplete":false
              }]
            }"#,
        )
        .unwrap();

        fs::write(
            fork.join("summary.json"),
            r#"{"info":{"id":"sess-fork"},"session_kind":"fork","parent_session_id":"sess-parent","created_at":"2026-12-20T03:00:00Z","current_model_id":"grok-4.7"}"#,
        )
        .unwrap();
        fs::write(
            fork.join("usage.json"),
            r#"{
              "sessionId":"sess-fork",
              "turns":[
                {"turnNumber":1,"endedAt":"2026-12-20T02:00:00Z","inputTokens":1500,"outputTokens":200,"cachedReadTokens":1000,"totalTokens":1700,"modelCalls":2,"primaryModelId":"grok-4.7"},
                {"turnNumber":2,"endedAt":"2026-12-20T04:00:00Z","inputTokens":100,"outputTokens":20,"cachedReadTokens":0,"totalTokens":120,"modelCalls":1,"primaryModelId":"grok-4.6"}
              ]
            }"#,
        )
        .unwrap();

        fs::write(
            child.join("summary.json"),
            r#"{"info":{"id":"sess-child"},"session_kind":"subagent","parent_session_id":"sess-parent","created_at":"2026-12-20T02:10:00Z"}"#,
        )
        .unwrap();
        fs::write(
            child.join("usage.json"),
            r#"{"sessionId":"sess-child","turns":[{"turnNumber":1,"endedAt":"2026-12-20T02:30:00Z","inputTokens":50,"outputTokens":5,"cachedReadTokens":0,"totalTokens":55,"modelCalls":1,"primaryModelId":"grok-4.7"}]}"#,
        )
        .unwrap();

        // 对话正文即使存在也不得进入用量结果。
        fs::write(parent.join("chat_history.jsonl"), r#"{"text":"secret prompt"}"#).unwrap();

        let mut scanner = GrokScanner::new();
        let (turns, scanned) = scanner.scan(&root);
        let _ = fs::remove_dir_all(&root);

        assert_eq!(scanned, 3);
        assert_eq!(turns.len(), 2);
        let parent_turn = turns.iter().find(|t| t.session_id == "sess-parent").unwrap();
        assert_eq!(parent_turn.input_tokens, 500);
        assert_eq!(parent_turn.cached_tokens, 1000);
        assert_eq!(parent_turn.output_tokens, 200);
        assert_eq!(parent_turn.total_tokens, 1700);
        assert_eq!(parent_turn.model, "grok-4.7");
        assert!((parent_turn.recorded_cost_usd - 0.02).abs() < 1e-9);
        let fork_turn = turns.iter().find(|t| t.session_id == "sess-fork").unwrap();
        assert_eq!(fork_turn.total_tokens, 120);
        assert_eq!(fork_turn.model, "grok-4.6");
        assert!(turns.iter().all(|t| t.session_id != "sess-child"));
    }
}
