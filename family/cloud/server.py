#!/usr/bin/env python3
"""与可 | YUKE Antigravity 家庭组算力脉搏 — 密封签名防篡改云端服务（Python 3.12 + SQLite）"""

import hashlib
import hmac
import json
import os
import sqlite3
import threading
import time
import urllib.request
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import unquote, urlparse

BASE_DIR = Path(__file__).resolve().parent
DATA_DIR = Path(os.environ.get("DATA_DIR", str(BASE_DIR / "data")))
DATA_DIR.mkdir(parents=True, exist_ok=True)
DB_PATH = DATA_DIR / "pulse.sqlite3"
HTML_PATH = BASE_DIR / "dashboard.html"

HOST = os.environ.get("HOST", "127.0.0.1")
PORT = int(os.environ.get("PORT", "8788"))
SYNC_PATH = os.environ.get("SYNC_PATH", "/api/sync").strip()
if not SYNC_PATH.startswith("/"):
    SYNC_PATH = "/" + SYNC_PATH
SIGN_SECRET = os.environ.get("SIGN_SECRET", "").strip()
ADMIN_PASS = os.environ.get("ADMIN_PASS", "").strip()

CN_TZ = timezone(timedelta(hours=8))
DB_LOCK = threading.Lock()
NONCE_LOCK = threading.Lock()
SEEN_NONCES: dict[str, int] = {}
MAX_CLOCK_SKEW_MS = 5 * 60 * 1000

# 客户端自更新：定时从 GitHub Release 拉取最新家庭版，缓存到本机后经隐蔽同步路径镜像分发
# （国内家庭成员直连 GitHub 下载常常很慢）
UPDATE_REPO = os.environ.get("UPDATE_REPO", "DeepLeap/hearthpulse").strip()
UPDATE_ASSET = os.environ.get("UPDATE_ASSET", "YukeAgyPulse.exe").strip()
UPDATE_INTERVAL_S = int(os.environ.get("UPDATE_INTERVAL_S", "1800"))
UPDATE_DIR = DATA_DIR / "updates"
UPDATE_LOCK = threading.Lock()
UPDATE_STATE: dict = {}


def _http_get(url: str, accept: str, timeout: float = 30.0) -> bytes:
    req = urllib.request.Request(url, headers={"User-Agent": "hearthpulse-cloud", "Accept": accept})
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return resp.read()


def load_update_state() -> None:
    try:
        data = json.loads((UPDATE_DIR / "state.json").read_text(encoding="utf-8"))
        if isinstance(data, dict) and (UPDATE_DIR / str(data.get("file") or "-")).exists():
            with UPDATE_LOCK:
                UPDATE_STATE.clear()
                UPDATE_STATE.update(data)
    except Exception:
        pass


def refresh_update_cache() -> dict:
    """拉取 GitHub 最新 Release，若含家庭版资产则下载、校验并缓存，返回当前更新状态"""
    if not UPDATE_REPO:
        return {}
    rel = json.loads(_http_get(f"https://api.github.com/repos/{UPDATE_REPO}/releases/latest", "application/vnd.github+json"))
    tag = str(rel.get("tag_name") or "")
    version = tag.lstrip("vV")
    asset = next((a for a in rel.get("assets") or [] if a.get("name") == UPDATE_ASSET), None)
    if not version or not asset:
        return dict(UPDATE_STATE)
    UPDATE_DIR.mkdir(parents=True, exist_ok=True)
    fname = f"{version}-{UPDATE_ASSET}"
    fpath = UPDATE_DIR / fname
    if not fpath.exists():
        blob = _http_get(asset["browser_download_url"], "application/octet-stream", timeout=180.0)
        if len(blob) < 512 * 1024 or blob[:2] != b"MZ":
            raise ValueError("Release 资产不是有效的 exe")
        tmp = fpath.with_suffix(".part")
        tmp.write_bytes(blob)
        tmp.replace(fpath)
    data = fpath.read_bytes()
    state = {
        "version": version,
        "notes": clamp_str(rel.get("body") or "", 2000),
        "published_at": str(rel.get("published_at") or ""),
        "file": fname,
        "sha256": hashlib.sha256(data).hexdigest(),
        "size": len(data),
        "fallback_url": str(asset.get("browser_download_url") or ""),
        "checked_at": now_ms(),
    }
    (UPDATE_DIR / "state.json").write_text(json.dumps(state, ensure_ascii=False), encoding="utf-8")
    with UPDATE_LOCK:
        UPDATE_STATE.clear()
        UPDATE_STATE.update(state)
    # 只保留最新一份缓存
    for old in UPDATE_DIR.glob(f"*-{UPDATE_ASSET}"):
        if old.name != fname:
            old.unlink(missing_ok=True)
    return state


def update_loop() -> None:
    load_update_state()
    while True:
        try:
            st = refresh_update_cache()
            if st:
                print(f"[update] 最新家庭版 v{st.get('version')}", flush=True)
        except Exception as exc:  # noqa: BLE001
            print(f"[update] 检查更新失败：{exc}", flush=True)
        time.sleep(max(300, UPDATE_INTERVAL_S))


def client_update_info() -> dict | None:
    with UPDATE_LOCK:
        st = dict(UPDATE_STATE)
    if not st.get("version"):
        return None
    return {
        "version": st["version"],
        "notes": st.get("notes", ""),
        "published_at": st.get("published_at", ""),
        "download_path": f"{SYNC_PATH.rstrip('/')}/client/{UPDATE_ASSET}",
        "fallback_url": st.get("fallback_url", ""),
        "sha256": st.get("sha256", ""),
        "size": st.get("size", 0),
    }


def now_ms() -> int:
    return int(time.time() * 1000)


def fmt_tok_short(n: int) -> str:
    if n < 1000:
        return str(n)
    if n < 1_000_000:
        return f"{n / 1000:.1f}K"
    if n < 1_000_000_000:
        return f"{n / 1_000_000:.2f}M"
    return f"{n / 1_000_000_000:.2f}B"


def get_conn() -> sqlite3.Connection:
    conn = sqlite3.connect(str(DB_PATH), timeout=15.0)
    conn.row_factory = sqlite3.Row
    conn.execute("PRAGMA journal_mode=WAL")
    conn.execute("PRAGMA synchronous=NORMAL")
    return conn


def init_db() -> None:
    with DB_LOCK:
        conn = get_conn()
        try:
            conn.executescript(
                """
                CREATE TABLE IF NOT EXISTS members (
                  device_id TEXT PRIMARY KEY,
                  alias TEXT NOT NULL DEFAULT '',
                  reported_name TEXT NOT NULL DEFAULT '',
                  hostname TEXT NOT NULL DEFAULT '',
                  username TEXT NOT NULL DEFAULT '',
                  client_version TEXT NOT NULL DEFAULT '',
                  app_sources TEXT NOT NULL DEFAULT '',
                  today_date TEXT NOT NULL DEFAULT '',
                  today_tokens INTEGER NOT NULL DEFAULT 0,
                  today_input INTEGER NOT NULL DEFAULT 0,
                  today_output INTEGER NOT NULL DEFAULT 0,
                  today_cached INTEGER NOT NULL DEFAULT 0,
                  today_requests INTEGER NOT NULL DEFAULT 0,
                  today_cost_usd REAL NOT NULL DEFAULT 0,
                  d7_tokens INTEGER NOT NULL DEFAULT 0,
                  d7_cost_usd REAL NOT NULL DEFAULT 0,
                  d7_requests INTEGER NOT NULL DEFAULT 0,
                  d30_tokens INTEGER NOT NULL DEFAULT 0,
                  d30_cost_usd REAL NOT NULL DEFAULT 0,
                  d30_requests INTEGER NOT NULL DEFAULT 0,
                  h5_tokens INTEGER NOT NULL DEFAULT 0,
                  h5_cost_usd REAL NOT NULL DEFAULT 0,
                  h5_requests INTEGER NOT NULL DEFAULT 0,
                  h24_tokens INTEGER NOT NULL DEFAULT 0,
                  h24_input INTEGER NOT NULL DEFAULT 0,
                  h24_output INTEGER NOT NULL DEFAULT 0,
                  h24_cached INTEGER NOT NULL DEFAULT 0,
                  h24_requests INTEGER NOT NULL DEFAULT 0,
                  h24_cost_usd REAL NOT NULL DEFAULT 0,
                  pool_usage_json TEXT NOT NULL DEFAULT '{}',
                  quota_json TEXT NOT NULL DEFAULT '{}',
                  models_json TEXT NOT NULL DEFAULT '[]',
                  daily_json TEXT NOT NULL DEFAULT '[]',
                  hourly_json TEXT NOT NULL DEFAULT '[]',
                  timeline_json TEXT NOT NULL DEFAULT '[]',
                  cli_available INTEGER NOT NULL DEFAULT 0,
                  tamper_count INTEGER NOT NULL DEFAULT 0,
                  tamper_note TEXT NOT NULL DEFAULT '',
                  tamper_at INTEGER NOT NULL DEFAULT 0,
                  last_sync_at INTEGER NOT NULL DEFAULT 0,
                  created_at INTEGER NOT NULL DEFAULT 0
                );

                CREATE TABLE IF NOT EXISTS sync_events (
                  id INTEGER PRIMARY KEY AUTOINCREMENT,
                  device_id TEXT NOT NULL,
                  synced_at INTEGER NOT NULL,
                  today_tokens INTEGER NOT NULL DEFAULT 0,
                  today_cost_usd REAL NOT NULL DEFAULT 0,
                  gemini_5h_pct REAL,
                  gemini_weekly_pct REAL,
                  third_party_weekly_pct REAL
                );

                CREATE INDEX IF NOT EXISTS idx_sync_events_device_time
                  ON sync_events(device_id, synced_at DESC);

                CREATE TABLE IF NOT EXISTS settings (
                  key TEXT PRIMARY KEY,
                  value TEXT NOT NULL
                );
                """
            )
            # 平滑补齐告警列与 5h/双池统计列（兼容已有旧库）
            for stmt in (
                "ALTER TABLE members ADD COLUMN tamper_count INTEGER NOT NULL DEFAULT 0",
                "ALTER TABLE members ADD COLUMN tamper_note TEXT NOT NULL DEFAULT ''",
                "ALTER TABLE members ADD COLUMN tamper_at INTEGER NOT NULL DEFAULT 0",
                "ALTER TABLE members ADD COLUMN h5_tokens INTEGER NOT NULL DEFAULT 0",
                "ALTER TABLE members ADD COLUMN h5_cost_usd REAL NOT NULL DEFAULT 0",
                "ALTER TABLE members ADD COLUMN h5_requests INTEGER NOT NULL DEFAULT 0",
                "ALTER TABLE members ADD COLUMN h24_tokens INTEGER NOT NULL DEFAULT 0",
                "ALTER TABLE members ADD COLUMN h24_input INTEGER NOT NULL DEFAULT 0",
                "ALTER TABLE members ADD COLUMN h24_output INTEGER NOT NULL DEFAULT 0",
                "ALTER TABLE members ADD COLUMN h24_cached INTEGER NOT NULL DEFAULT 0",
                "ALTER TABLE members ADD COLUMN h24_requests INTEGER NOT NULL DEFAULT 0",
                "ALTER TABLE members ADD COLUMN h24_cost_usd REAL NOT NULL DEFAULT 0",
                "ALTER TABLE members ADD COLUMN pool_usage_json TEXT NOT NULL DEFAULT '{}'",
            ):
                try:
                    conn.execute(stmt)
                except sqlite3.OperationalError:
                    pass
            conn.commit()
        finally:
            conn.close()


def safe_eq(a: str, b: str) -> bool:
    return bool(b) and hmac.compare_digest(a.encode("utf-8"), b.encode("utf-8"))


def verify_signed_request(ts_header: str, nonce: str, sig_hex: str, raw_body: bytes) -> bool:
    if not SIGN_SECRET or not ts_header or not nonce or not sig_hex:
        return False
    if len(nonce) < 8 or len(nonce) > 64 or len(sig_hex) != 64:
        return False
    try:
        ts_val = int(ts_header)
    except ValueError:
        return False
    now = now_ms()
    if abs(now - ts_val) > MAX_CLOCK_SKEW_MS:
        return False

    # 校验整包字节级 HMAC-SHA256 签名
    prefix = f"{ts_header}.{nonce}.".encode("utf-8")
    expected = hmac.new(SIGN_SECRET.encode("utf-8"), prefix + raw_body, hashlib.sha256).hexdigest()
    if not hmac.compare_digest(expected, sig_hex.lower()):
        return False

    # 校验 Nonce 唯一性（防重放攻击）
    with NONCE_LOCK:
        cutoff = now - MAX_CLOCK_SKEW_MS - 60_000
        if len(SEEN_NONCES) > 4096:
            expired = [k for k, v in SEEN_NONCES.items() if v < cutoff]
            for k in expired:
                SEEN_NONCES.pop(k, None)
        if nonce in SEEN_NONCES:
            return False
        SEEN_NONCES[nonce] = now
    return True


DEFAULT_QUOTA_BASIS = {
    "plan_label": "Ultra 20x",
    "gemini_5h_usd": 370.0,
    "gemini_weekly_usd": 1330.0,
    "third_party_5h_usd": 12.5,
    "third_party_weekly_usd": 45.0,
}


def derive_5h_usd(weekly_usd: float, default_weekly: float, default_5h: float, min_val: float) -> float:
    if abs(weekly_usd - default_weekly) < 0.01:
        return default_5h
    return max(min_val, round(weekly_usd / 3.6, 1))


def load_quota_basis(conn: sqlite3.Connection) -> dict:
    row = conn.execute("SELECT value FROM settings WHERE key = 'quota_basis'").fetchone()
    if not row:
        return dict(DEFAULT_QUOTA_BASIS)
    parsed = safe_json_loads(row["value"], {})
    if not isinstance(parsed, dict):
        return dict(DEFAULT_QUOTA_BASIS)
    g_weekly = max(10.0, round(to_num(parsed.get("gemini_weekly_usd"), 1330.0), 2))
    tp_weekly = max(1.0, round(to_num(parsed.get("third_party_weekly_usd"), 45.0), 2))
    raw_g5h = parsed.get("gemini_5h_usd")
    raw_tp5h = parsed.get("third_party_5h_usd")
    g_5h = (
        max(5.0, round(to_num(raw_g5h, 370.0), 2))
        if raw_g5h is not None and to_num(raw_g5h, 0.0) > 0
        else derive_5h_usd(g_weekly, 1330.0, 370.0, 5.0)
    )
    tp_5h = (
        max(0.5, round(to_num(raw_tp5h, 12.5), 2))
        if raw_tp5h is not None and to_num(raw_tp5h, 0.0) > 0
        else derive_5h_usd(tp_weekly, 45.0, 12.5, 0.5)
    )
    return {
        "plan_label": clamp_str(parsed.get("plan_label") or "Ultra 20x", 32) or "Ultra 20x",
        "gemini_5h_usd": g_5h,
        "gemini_weekly_usd": g_weekly,
        "third_party_5h_usd": tp_5h,
        "third_party_weekly_usd": tp_weekly,
    }


def is_third_party_model(name) -> bool:
    s = str(name or "").lower()
    return any(k in s for k in ("claude", "gpt", "opus", "sonnet", "haiku"))


def calc_timeline_window(recent_timeline, now_ms_val: int, hours: int) -> dict:
    cutoff = now_ms_val - hours * 3600 * 1000
    total_tokens = 0
    input_tokens = 0
    output_tokens = 0
    cached_tokens = 0
    total_reqs = 0
    gemini_usd = 0.0
    tp_usd = 0.0
    gemini_tokens = 0
    tp_tokens = 0
    for slot in recent_timeline if isinstance(recent_timeline, list) else []:
        if not isinstance(slot, dict):
            continue
        end_ts = to_int(slot.get("end_ts"))
        if end_ts < cutoff:
            continue
        tok = to_int(slot.get("total_tokens"))
        inp = to_int(slot.get("input_tokens"))
        out = to_int(slot.get("output_tokens"))
        cac = to_int(slot.get("cached_tokens"))
        req = to_int(slot.get("requests"))
        usd = to_num(slot.get("cost_usd"))
        total_tokens += tok
        input_tokens += inp
        output_tokens += out
        cached_tokens += cac
        total_reqs += req
        if is_third_party_model(slot.get("model") or slot.get("display_name")):
            tp_usd += usd
            tp_tokens += tok
        else:
            gemini_usd += usd
            gemini_tokens += tok
    return {
        "total_tokens": total_tokens,
        "input_tokens": input_tokens,
        "output_tokens": output_tokens,
        "cached_tokens": cached_tokens,
        "requests": total_reqs,
        "cost_usd": round(gemini_usd + tp_usd, 4),
        "gemini_usd": round(gemini_usd, 4),
        "third_party_usd": round(tp_usd, 4),
        "gemini_tokens": gemini_tokens,
        "third_party_tokens": tp_tokens,
    }


def calc_timeline_h5(recent_timeline, now_ms_val: int) -> dict:
    return calc_timeline_window(recent_timeline, now_ms_val, 5)


def clamp_str(v, max_len: int = 120) -> str:
    return str("" if v is None else v).strip()[:max_len]


def to_num(v, default: float = 0.0) -> float:
    try:
        f = float(v)
        return f if f >= 0 and f == f else default
    except Exception:
        return default


def to_int(v, default: int = 0) -> int:
    return int(round(to_num(v, float(default))))


def safe_json_loads(text: str, fallback):
    try:
        val = json.loads(text)
        return fallback if val is None else val
    except Exception:
        return fallback


ANNOUNCEMENT_MAX_LEN = 1000


def load_announcement(conn: sqlite3.Connection) -> dict:
    row = conn.execute("SELECT value FROM settings WHERE key = 'announcement'").fetchone()
    parsed = safe_json_loads(row["value"], {}) if row else {}
    if not isinstance(parsed, dict):
        parsed = {}
    return {
        "text": str(parsed.get("text") or "")[:ANNOUNCEMENT_MAX_LEN],
        "updated_at": to_int(parsed.get("updated_at")),
    }


def clean_announcement_text(raw) -> str:
    """保留换行，去掉行尾空白与控制字符，最多保留连续 2 个空行"""
    text = str(raw or "").replace("\r\n", "\n").replace("\r", "\n")
    text = "".join(ch for ch in text if ch == "\n" or ch == "\t" or ord(ch) >= 32)
    lines = [ln.rstrip() for ln in text.split("\n")]
    out, blank = [], 0
    for ln in lines:
        blank = blank + 1 if not ln else 0
        if blank <= 2:
            out.append(ln)
    return "\n".join(out).strip()[:ANNOUNCEMENT_MAX_LEN]


def extract_quota_metrics(quota: dict):
    g5h = None
    g_week = None
    tp_week = None
    for g in quota.get("groups") or []:
        if not isinstance(g, dict):
            continue
        for b in g.get("buckets") or []:
            if not isinstance(b, dict):
                continue
            bid = str(b.get("id") or "").lower()
            frac = b.get("remaining_fraction")
            pct = round(float(frac) * 100.0, 1) if isinstance(frac, (int, float)) else None
            if bid == "gemini-5h":
                g5h = None if b.get("disabled") else pct
            elif bid == "gemini-weekly":
                g_week = None if b.get("disabled") else pct
            elif bid == "3p-weekly":
                tp_week = None if b.get("disabled") else pct
    return g5h, g_week, tp_week


def sum_daily_window(daily, cn_now: datetime, days: int) -> dict:
    """按服务器（北京时间）日期，从成员逐日明细中滑窗汇总最近 N 天"""
    keys = {(cn_now - timedelta(days=i)).strftime("%Y-%m-%d") for i in range(days)}
    out = {"total_tokens": 0, "cost_usd": 0.0, "requests": 0, "gemini_usd": 0.0, "third_party_usd": 0.0}
    for d in daily if isinstance(daily, list) else []:
        if not isinstance(d, dict) or str(d.get("date") or "") not in keys:
            continue
        cost = to_num(d.get("cost_usd"))
        out["total_tokens"] += to_int(d.get("total_tokens"))
        out["cost_usd"] += cost
        out["requests"] += to_int(d.get("requests"))
        if d.get("gemini_usd") is None and d.get("third_party_usd") is None:
            out["gemini_usd"] += cost
        else:
            out["gemini_usd"] += to_num(d.get("gemini_usd"))
            out["third_party_usd"] += to_num(d.get("third_party_usd"))
    for k in ("cost_usd", "gemini_usd", "third_party_usd"):
        out[k] = round(out[k], 4)
    return out


def pool_pair(pool) -> tuple:
    if not isinstance(pool, dict):
        return 0.0, 0.0
    return round(to_num(pool.get("gemini_usd")), 4), round(to_num(pool.get("third_party_usd")), 4)


def member_public_name(m: dict) -> str:
    name = (m.get("alias") or "").strip() or (m.get("reported_name") or "").strip()
    return name or f"成员 {str(m.get('device_id') or '')[-4:]}"


FAMILY_PERIODS = ("h5", "h24", "today", "d7", "d30")
FAMILY_KEYS = ("total_tokens", "cost_usd", "requests", "gemini_usd", "third_party_usd")


def build_member_family_view(ov: dict, self_device_id: str) -> dict:
    """成员端家庭视图：只暴露昵称与汇总用量，不含主机名、用户名、设备 ID 与告警细节"""
    totals = {p: {k: 0 for k in FAMILY_KEYS} for p in FAMILY_PERIODS}
    members = []
    for m in ov.get("members") or []:
        models = m.get("models") or []
        top = models[0] if models and isinstance(models[0], dict) else {}
        row = {
            "name": member_public_name(m),
            "is_self": bool(self_device_id) and m.get("device_id") == self_device_id,
            "is_online": bool(m.get("is_online")),
            "last_sync_at": int(m.get("last_sync_at") or 0),
            "top_model": clamp_str(top.get("display_name") or top.get("model"), 48),
        }
        for p in FAMILY_PERIODS:
            src = m.get(p) if isinstance(m.get(p), dict) else {}
            if p == "today" and not m.get("is_today_fresh"):
                src = {}
            item = {
                "total_tokens": to_int(src.get("total_tokens")),
                "cost_usd": round(to_num(src.get("cost_usd")), 4),
                "requests": to_int(src.get("requests")),
                "gemini_usd": round(to_num(src.get("gemini_usd")), 4),
                "third_party_usd": round(to_num(src.get("third_party_usd")), 4),
            }
            row[p] = item
            for k in FAMILY_KEYS:
                totals[p][k] += item[k]
        members.append(row)
    for p in FAMILY_PERIODS:
        for k in ("cost_usd", "gemini_usd", "third_party_usd"):
            totals[p][k] = round(totals[p][k], 4)

    summary = ov.get("summary") or {}
    return {
        "generated_at": int(ov.get("server_ts") or now_ms()),
        "cn_date": ov.get("cn_date") or "",
        "member_count": len(members),
        "online_count": int(summary.get("online_count") or 0),
        "totals": totals,
        "members": members,
        "daily": [
            {
                "date": d.get("date"),
                "label": d.get("label"),
                "total_tokens": to_int(d.get("total_tokens")),
                "cost_usd": round(to_num(d.get("cost_usd")), 4),
            }
            for d in ov.get("family_daily") or []
        ],
        "hourly_today": [
            {"hour": h.get("hour"), "total_tokens": to_int(h.get("total_tokens")), "cost_usd": round(to_num(h.get("cost_usd")), 4)}
            for h in ov.get("family_hourly_today") or []
        ],
        "models": [
            {"model": m.get("model"), "total_tokens": to_int(m.get("total_tokens")), "cost_usd": round(to_num(m.get("cost_usd")), 4)}
            for m in (ov.get("family_models") or [])[:6]
        ],
        "announcement": ov.get("announcement") or {"text": "", "updated_at": 0},
    }


class PulseHandler(BaseHTTPRequestHandler):
    server_version = "nginx"
    sys_version = ""

    def log_message(self, fmt, *args):
        ts = datetime.now(CN_TZ).strftime("%H:%M:%S")
        print(f"[{ts}] {self.command} -> {fmt % args}", flush=True)

    def send_cors_headers(self):
        self.send_header("Access-Control-Allow-Origin", "*")
        self.send_header("Access-Control-Allow-Methods", "GET, POST, PATCH, DELETE, OPTIONS")
        self.send_header("Access-Control-Allow-Headers", "Content-Type, Authorization, X-Admin-Pass")

    def send_stealth_404(self):
        body = b"404 page not found\n"
        self.send_response(404)
        self.send_header("Content-Type", "text/plain; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def send_json(self, data: dict, status: int = 200):
        body = json.dumps(data, ensure_ascii=False).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(body)))
        self.send_cors_headers()
        self.end_headers()
        self.wfile.write(body)

    def send_html(self, html_bytes: bytes, status: int = 200):
        self.send_response(status)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Content-Length", str(len(html_bytes)))
        self.end_headers()
        self.wfile.write(html_bytes)

    def read_raw_body(self) -> bytes | None:
        length = int(self.headers.get("Content-Length", "0") or "0")
        if length <= 0 or length > 512 * 1024:
            return None
        return self.rfile.read(length)

    def get_bearer(self) -> str:
        auth = self.headers.get("Authorization", "")
        if auth.lower().startswith("bearer "):
            return auth[7:].strip()
        return ""

    def is_admin_authed(self) -> bool:
        pw = self.headers.get("X-Admin-Pass", "").strip() or self.get_bearer()
        return safe_eq(pw, ADMIN_PASS)

    def do_OPTIONS(self):
        self.send_response(204)
        self.send_cors_headers()
        self.send_header("Access-Control-Max-Age", "86400")
        self.end_headers()

    def do_GET(self):
        path = urlparse(self.path).path
        if path in ("/", "/index.html"):
            if HTML_PATH.exists():
                self.send_html(HTML_PATH.read_bytes())
            else:
                self.send_stealth_404()
            return

        if path == "/api/overview":
            self.handle_overview()
            return

        if path == f"{SYNC_PATH.rstrip('/')}/client/{UPDATE_ASSET}":
            self.handle_client_download()
            return

        # 其余未授权探测路径统一黑洞 404
        self.send_stealth_404()

    def do_POST(self):
        path = urlparse(self.path).path
        if path == SYNC_PATH:
            self.handle_signed_sync()
            return

        if path == "/api/settings":
            self.handle_update_settings()
            return

        if path == "/api/announcement":
            self.handle_update_announcement()
            return

        if path == "/api/update/refresh":
            if not self.is_admin_authed():
                self.send_json({"ok": False, "error": "管理员口令不正确"}, 401)
                return
            try:
                refresh_update_cache()
                self.send_json({"ok": True, "client_update": client_update_info()})
            except Exception as exc:  # noqa: BLE001
                self.send_json({"ok": False, "error": f"检查更新失败：{exc}"}, 502)
            return

        if path.startswith("/api/member/") and path.endswith("/clear-alert"):
            mid = path[len("/api/member/"):-len("/clear-alert")]
            self.handle_clear_alert(unquote(mid))
            return

        self.send_stealth_404()

    def do_PATCH(self):
        path = urlparse(self.path).path
        if path.startswith("/api/member/"):
            device_id = unquote(path[len("/api/member/"):])
            self.handle_patch_member(device_id)
            return
        self.send_stealth_404()

    def do_DELETE(self):
        path = urlparse(self.path).path
        if path.startswith("/api/member/"):
            device_id = unquote(path[len("/api/member/"):])
            self.handle_delete_member(device_id)
            return
        self.send_stealth_404()

    def handle_signed_sync(self):
        raw_body = self.read_raw_body()
        if not raw_body:
            self.send_stealth_404()
            return

        ts_hdr = self.headers.get("X-P-Ts", "").strip()
        nonce_hdr = self.headers.get("X-P-Nonce", "").strip()
        sig_hdr = self.headers.get("X-P-Sig", "").strip()
        if not verify_signed_request(ts_hdr, nonce_hdr, sig_hdr, raw_body):
            # 验签失败或重放一律黑洞 404，不向探测者透露原因
            self.send_stealth_404()
            return

        try:
            body = json.loads(raw_body.decode("utf-8"))
        except Exception:
            self.send_stealth_404()
            return

        if not isinstance(body, dict):
            self.send_stealth_404()
            return

        device_id = clamp_str(body.get("device_id"), 80)
        if len(device_id) < 4:
            self.send_stealth_404()
            return

        ts = now_ms()
        cn_hm = datetime.fromtimestamp(ts / 1000.0, tz=CN_TZ).strftime("%m-%d %H:%M")

        reported_name = clamp_str(body.get("reported_name") or body.get("member_name"), 60)
        hostname = clamp_str(body.get("hostname"), 80)
        username = clamp_str(body.get("username"), 80)
        client_version = clamp_str(body.get("client_version"), 32)
        raw_sources = body.get("app_sources")
        if isinstance(raw_sources, list):
            app_sources = ",".join(clamp_str(s, 24) for s in raw_sources if clamp_str(s, 24))
        else:
            app_sources = clamp_str(raw_sources, 120)

        today = body.get("today") if isinstance(body.get("today"), dict) else {}
        d7 = body.get("d7") if isinstance(body.get("d7"), dict) else {}
        d30 = body.get("d30") if isinstance(body.get("d30"), dict) else {}
        h5 = body.get("h5") if isinstance(body.get("h5"), dict) else None
        h24 = body.get("h24") if isinstance(body.get("h24"), dict) else None
        pool_usage = body.get("pool_usage") if isinstance(body.get("pool_usage"), dict) else {}
        quota = body.get("quota") if isinstance(body.get("quota"), dict) else {}
        models = body.get("models")[:16] if isinstance(body.get("models"), list) else []
        daily = body.get("daily")[-30:] if isinstance(body.get("daily"), list) else []
        hourly_today = body.get("hourly_today")[:24] if isinstance(body.get("hourly_today"), list) else []
        recent_timeline = body.get("recent_timeline")[:40] if isinstance(body.get("recent_timeline"), list) else []

        today_date = clamp_str(today.get("date"), 16)
        today_tokens = to_int(today.get("total_tokens"))
        today_input = to_int(today.get("input_tokens"))
        today_output = to_int(today.get("output_tokens"))
        today_cached = to_int(today.get("cached_tokens"))
        today_reqs = to_int(today.get("requests"))
        today_cost = round(to_num(today.get("cost_usd")), 4)

        d7_tokens = to_int(d7.get("total_tokens"))
        d7_cost = round(to_num(d7.get("cost_usd")), 4)
        d7_reqs = to_int(d7.get("requests"))

        d30_tokens = to_int(d30.get("total_tokens"))
        d30_cost = round(to_num(d30.get("cost_usd")), 4)
        d30_reqs = to_int(d30.get("requests"))

        if h5 is not None:
            h5_tokens = to_int(h5.get("total_tokens"))
            h5_cost = round(to_num(h5.get("cost_usd")), 4)
            h5_reqs = to_int(h5.get("requests"))
        else:
            tl_h5_in = calc_timeline_h5(recent_timeline, ts)
            h5_tokens = tl_h5_in["total_tokens"]
            h5_cost = tl_h5_in["cost_usd"]
            h5_reqs = tl_h5_in["requests"]

        if h24 is not None:
            h24_tokens = to_int(h24.get("total_tokens"))
            h24_input = to_int(h24.get("input_tokens"))
            h24_output = to_int(h24.get("output_tokens"))
            h24_cached = to_int(h24.get("cached_tokens"))
            h24_reqs = to_int(h24.get("requests"))
            h24_cost = round(to_num(h24.get("cost_usd")), 4)
        else:
            tl_h24_in = calc_timeline_window(recent_timeline, ts, 24)
            h24_tokens = tl_h24_in["total_tokens"]
            h24_input = tl_h24_in["input_tokens"]
            h24_output = tl_h24_in["output_tokens"]
            h24_cached = tl_h24_in["cached_tokens"]
            h24_reqs = tl_h24_in["requests"]
            h24_cost = tl_h24_in["cost_usd"]

        pool_usage_json = json.dumps(pool_usage, ensure_ascii=False)[:6000]
        cli_available = 1 if quota.get("cli_available") else 0
        quota_json = json.dumps(quota, ensure_ascii=False)[:16000]
        models_json = json.dumps(models, ensure_ascii=False)[:16000]
        daily_json = json.dumps(daily, ensure_ascii=False)[:36000]
        hourly_json = json.dumps(hourly_today, ensure_ascii=False)[:8000]
        timeline_json = json.dumps(recent_timeline, ensure_ascii=False)[:28000]
        g5h, g_week, tp_week = extract_quota_metrics(quota)

        with DB_LOCK:
            conn = get_conn()
            try:
                prev = conn.execute("SELECT * FROM members WHERE device_id = ?", (device_id,)).fetchone()
                tamper_count = int(prev["tamper_count"] or 0) if prev else 0
                tamper_note = str(prev["tamper_note"] or "") if prev else ""
                tamper_at = int(prev["tamper_at"] or 0) if prev else 0

                # 同日单调高水位防回滚检测（防删除本地对话日志或篡改小数值）
                if prev and today_date and prev["today_date"] == today_date:
                    prev_today_tok = int(prev["today_tokens"] or 0)
                    prev_d7_tok = int(prev["d7_tokens"] or 0)
                    drop_today = prev_today_tok - today_tokens
                    drop_d7 = prev_d7_tok - d7_tokens

                    if drop_today > max(50_000, int(prev_today_tok * 0.05)):
                        tamper_count += 1
                        tamper_at = ts
                        tamper_note = (
                            f"{cn_hm} 检测到同日用量从 {fmt_tok_short(prev_today_tok)} 骤降至 "
                            f"{fmt_tok_short(today_tokens)}（疑似清理本地日志，已锁定保留当日高水位峰值）"
                        )
                        # 锁定保留高水位，不让删日志把当日统计洗白
                        today_tokens = prev_today_tok
                        today_input = max(today_input, int(prev["today_input"] or 0))
                        today_output = max(today_output, int(prev["today_output"] or 0))
                        today_cached = max(today_cached, int(prev["today_cached"] or 0))
                        today_reqs = max(today_reqs, int(prev["today_requests"] or 0))
                        today_cost = max(today_cost, float(prev["today_cost_usd"] or 0.0))
                        # 同时保留旧的高水位分时与时间轴，防止清空
                        if len(hourly_today) == 0 or sum(to_int(x.get("total_tokens")) for x in hourly_today if isinstance(x, dict)) < prev_today_tok:
                            hourly_json = str(prev["hourly_json"] or "[]")
                        if len(recent_timeline) == 0 and prev["timeline_json"]:
                            timeline_json = str(prev["timeline_json"])
                    elif drop_d7 > max(500_000, int(prev_d7_tok * 0.15)):
                        tamper_count += 1
                        tamper_at = ts
                        tamper_note = (
                            f"{cn_hm} 检测到近 7 天累计从 {fmt_tok_short(prev_d7_tok)} 异常回落至 "
                            f"{fmt_tok_short(d7_tokens)}（疑似删减历史会话文件，已锁定高水位）"
                        )
                        d7_tokens = prev_d7_tok
                        d7_cost = max(d7_cost, float(prev["d7_cost_usd"] or 0.0))
                        d7_reqs = max(d7_reqs, int(prev["d7_requests"] or 0))
                        d30_tokens = max(d30_tokens, int(prev["d30_tokens"] or 0))
                        d30_cost = max(d30_cost, float(prev["d30_cost_usd"] or 0.0))

                conn.execute(
                    """
                    INSERT INTO members (
                      device_id, alias, reported_name, hostname, username, client_version, app_sources,
                      today_date, today_tokens, today_input, today_output, today_cached, today_requests, today_cost_usd,
                      d7_tokens, d7_cost_usd, d7_requests,
                      d30_tokens, d30_cost_usd, d30_requests,
                      h5_tokens, h5_cost_usd, h5_requests,
                      h24_tokens, h24_input, h24_output, h24_cached, h24_requests, h24_cost_usd,
                      pool_usage_json,
                      quota_json, models_json, daily_json, hourly_json, timeline_json, cli_available,
                      tamper_count, tamper_note, tamper_at,
                      last_sync_at, created_at
                    ) VALUES (?, '', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                    ON CONFLICT(device_id) DO UPDATE SET
                      reported_name = excluded.reported_name,
                      hostname = excluded.hostname,
                      username = excluded.username,
                      client_version = excluded.client_version,
                      app_sources = excluded.app_sources,
                      today_date = excluded.today_date,
                      today_tokens = excluded.today_tokens,
                      today_input = excluded.today_input,
                      today_output = excluded.today_output,
                      today_cached = excluded.today_cached,
                      today_requests = excluded.today_requests,
                      today_cost_usd = excluded.today_cost_usd,
                      d7_tokens = excluded.d7_tokens,
                      d7_cost_usd = excluded.d7_cost_usd,
                      d7_requests = excluded.d7_requests,
                      d30_tokens = excluded.d30_tokens,
                      d30_cost_usd = excluded.d30_cost_usd,
                      d30_requests = excluded.d30_requests,
                      h5_tokens = excluded.h5_tokens,
                      h5_cost_usd = excluded.h5_cost_usd,
                      h5_requests = excluded.h5_requests,
                      h24_tokens = excluded.h24_tokens,
                      h24_input = excluded.h24_input,
                      h24_output = excluded.h24_output,
                      h24_cached = excluded.h24_cached,
                      h24_requests = excluded.h24_requests,
                      h24_cost_usd = excluded.h24_cost_usd,
                      pool_usage_json = excluded.pool_usage_json,
                      quota_json = excluded.quota_json,
                      models_json = excluded.models_json,
                      daily_json = excluded.daily_json,
                      hourly_json = excluded.hourly_json,
                      timeline_json = excluded.timeline_json,
                      cli_available = excluded.cli_available,
                      tamper_count = excluded.tamper_count,
                      tamper_note = excluded.tamper_note,
                      tamper_at = excluded.tamper_at,
                      last_sync_at = excluded.last_sync_at
                    """,
                    (
                        device_id,
                        reported_name,
                        hostname,
                        username,
                        client_version,
                        app_sources,
                        today_date,
                        today_tokens,
                        today_input,
                        today_output,
                        today_cached,
                        today_reqs,
                        today_cost,
                        d7_tokens,
                        d7_cost,
                        d7_reqs,
                        d30_tokens,
                        d30_cost,
                        d30_reqs,
                        h5_tokens,
                        h5_cost,
                        h5_reqs,
                        h24_tokens,
                        h24_input,
                        h24_output,
                        h24_cached,
                        h24_reqs,
                        h24_cost,
                        pool_usage_json,
                        quota_json,
                        models_json,
                        daily_json,
                        hourly_json,
                        timeline_json,
                        cli_available,
                        tamper_count,
                        tamper_note,
                        tamper_at,
                        ts,
                        ts,
                    ),
                )
                conn.execute(
                    """
                    INSERT INTO sync_events (
                      device_id, synced_at, today_tokens, today_cost_usd,
                      gemini_5h_pct, gemini_weekly_pct, third_party_weekly_pct
                    ) VALUES (?, ?, ?, ?, ?, ?, ?)
                    """,
                    (device_id, ts, today_tokens, today_cost, g5h, g_week, tp_week),
                )
                conn.execute(
                    """
                    DELETE FROM sync_events
                    WHERE device_id = ?
                      AND id NOT IN (
                        SELECT id FROM sync_events WHERE device_id = ?
                        ORDER BY synced_at DESC LIMIT 40
                      )
                    """,
                    (device_id, device_id),
                )
                row = conn.execute("SELECT alias FROM members WHERE device_id = ?", (device_id,)).fetchone()
                quota_basis = load_quota_basis(conn)
                conn.commit()
                alias = row["alias"] if row else ""
            finally:
                conn.close()

        # 回执中附带家庭组脱敏汇总，供成员端「家庭」视图展示（失败不影响同步本身）
        family = None
        try:
            family = build_member_family_view(self.build_overview(), device_id)
        except Exception as exc:  # noqa: BLE001
            print(f"[family-view] 汇总失败：{exc}", flush=True)

        self.send_json({"ok": True, "ts": ts, "alias": alias, "quota_basis": quota_basis, "family": family, "client_update": client_update_info()})

    def handle_client_download(self):
        with UPDATE_LOCK:
            fname = str(UPDATE_STATE.get("file") or "")
        fpath = UPDATE_DIR / fname if fname else None
        if not fpath or not fpath.exists():
            self.send_stealth_404()
            return
        data = fpath.read_bytes()
        self.send_response(200)
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(data)

    def handle_overview(self):
        if not self.is_admin_authed():
            self.send_json({"ok": False, "error": "管理员口令不正确"}, 401)
            return
        self.send_json(self.build_overview())

    def build_overview(self) -> dict:
        ts = now_ms()
        cn_now = datetime.fromtimestamp(ts / 1000.0, tz=CN_TZ)
        cn_date = cn_now.strftime("%Y-%m-%d")

        with DB_LOCK:
            conn = get_conn()
            try:
                quota_basis = load_quota_basis(conn)
                announcement = load_announcement(conn)
                member_rows = conn.execute("SELECT * FROM members ORDER BY last_sync_at DESC").fetchall()
                event_rows = conn.execute(
                    """
                    SELECT device_id, synced_at, today_tokens, today_cost_usd,
                           gemini_5h_pct, gemini_weekly_pct, third_party_weekly_pct
                    FROM sync_events ORDER BY synced_at DESC LIMIT 200
                    """
                ).fetchall()
            finally:
                conn.close()

        events_by_dev = {}
        for ev in event_rows:
            arr = events_by_dev.setdefault(ev["device_id"], [])
            if len(arr) < 12:
                arr.append(dict(ev))

        fam_today_tok = 0
        fam_today_cost = 0.0
        fam_today_reqs = 0
        fam_d7_tok = 0
        fam_d7_cost = 0.0
        fam_d30_tok = 0
        fam_d30_cost = 0.0
        fam_h5_tok = 0
        fam_h5_cost = 0.0
        fam_h5_g_usd = 0.0
        fam_h5_tp_usd = 0.0
        fam_h24_tok = 0
        fam_h24_cost = 0.0
        fam_h24_reqs = 0
        fam_h24_g_usd = 0.0
        fam_h24_tp_usd = 0.0
        online_count = 0

        daily_merge = {}
        hourly_merge = [
            {"hour": f"{h:02d}:00", "total_tokens": 0, "cost_usd": 0.0, "requests": 0}
            for h in range(24)
        ]
        model_merge = {}
        members = []

        for r in member_rows:
            quota = safe_json_loads(r["quota_json"], {})
            models = safe_json_loads(r["models_json"], [])
            daily = safe_json_loads(r["daily_json"], [])
            hourly_today = safe_json_loads(r["hourly_json"], [])
            recent_timeline = safe_json_loads(r["timeline_json"], [])
            raw_pool_usage = safe_json_loads(r["pool_usage_json"], {})
            if not isinstance(raw_pool_usage, dict):
                raw_pool_usage = {}
            is_online = (ts - int(r["last_sync_at"] or 0)) <= 10 * 60 * 1000
            is_today_fresh = (not r["today_date"]) or (r["today_date"] == cn_date)

            # 近 5 小时滑动窗口：仅当在线且客户端上报了有效 pool_usage.h5 时信任上报值，否则用时间轴实时滑动重算防幽灵数据
            tl_h5 = calc_timeline_h5(recent_timeline, ts)
            reported_h5_pool = raw_pool_usage.get("h5") if isinstance(raw_pool_usage.get("h5"), dict) else None
            if is_online and reported_h5_pool is not None:
                h5_g_usd = round(to_num(reported_h5_pool.get("gemini_usd")), 4)
                h5_tp_usd = round(to_num(reported_h5_pool.get("third_party_usd")), 4)
                h5_g_tok = to_int(reported_h5_pool.get("gemini_tokens"))
                h5_tp_tok = to_int(reported_h5_pool.get("third_party_tokens"))
                h5_tot_tok = int(r["h5_tokens"] or 0) or (h5_g_tok + h5_tp_tok)
                h5_tot_usd = round(float(r["h5_cost_usd"] or 0.0) or (h5_g_usd + h5_tp_usd), 4)
                h5_tot_reqs = int(r["h5_requests"] or 0)
            else:
                h5_g_usd = tl_h5["gemini_usd"]
                h5_tp_usd = tl_h5["third_party_usd"]
                h5_g_tok = tl_h5["gemini_tokens"]
                h5_tp_tok = tl_h5["third_party_tokens"]
                h5_tot_tok = tl_h5["total_tokens"]
                h5_tot_usd = tl_h5["cost_usd"]
                h5_tot_reqs = tl_h5["requests"]

            resolved_pool_usage = dict(raw_pool_usage)
            resolved_pool_usage["h5"] = {
                "gemini_usd": h5_g_usd,
                "third_party_usd": h5_tp_usd,
                "gemini_tokens": h5_g_tok,
                "third_party_tokens": h5_tp_tok,
            }

            # 近 24 小时滑动窗口：在线且上报有效 pool_usage.h24 时采用精确值，否则滑窗计算并用当日高水位补齐防截断
            tl_h24 = calc_timeline_window(recent_timeline, ts, 24)
            reported_h24_pool = raw_pool_usage.get("h24") if isinstance(raw_pool_usage.get("h24"), dict) else None
            stored_h24_tok = int(r["h24_tokens"] or 0)
            if is_online and reported_h24_pool is not None and (stored_h24_tok > 0 or float(r["h24_cost_usd"] or 0.0) > 0 or tl_h24["total_tokens"] == 0):
                h24_g_usd = round(to_num(reported_h24_pool.get("gemini_usd")), 4)
                h24_tp_usd = round(to_num(reported_h24_pool.get("third_party_usd")), 4)
                h24_g_tok = to_int(reported_h24_pool.get("gemini_tokens"))
                h24_tp_tok = to_int(reported_h24_pool.get("third_party_tokens"))
                h24_tot_tok = stored_h24_tok or (h24_g_tok + h24_tp_tok)
                h24_tot_inp = int(r["h24_input"] or 0)
                h24_tot_out = int(r["h24_output"] or 0)
                h24_tot_cac = int(r["h24_cached"] or 0)
                h24_tot_usd = round(float(r["h24_cost_usd"] or 0.0) or (h24_g_usd + h24_tp_usd), 4)
                h24_tot_reqs = int(r["h24_requests"] or 0)
            else:
                h24_g_usd = tl_h24["gemini_usd"]
                h24_tp_usd = tl_h24["third_party_usd"]
                h24_g_tok = tl_h24["gemini_tokens"]
                h24_tp_tok = tl_h24["third_party_tokens"]
                h24_tot_tok = tl_h24["total_tokens"]
                h24_tot_inp = tl_h24["input_tokens"]
                h24_tot_out = tl_h24["output_tokens"]
                h24_tot_cac = tl_h24["cached_tokens"]
                h24_tot_usd = tl_h24["cost_usd"]
                h24_tot_reqs = tl_h24["requests"]
                today_tok_val = int(r["today_tokens"] or 0)
                if is_today_fresh and today_tok_val > h24_tot_tok:
                    extra_usd = max(0.0, float(r["today_cost_usd"] or 0.0) - h24_tot_usd)
                    h24_tot_tok = today_tok_val
                    h24_tot_inp = max(h24_tot_inp, int(r["today_input"] or 0))
                    h24_tot_out = max(h24_tot_out, int(r["today_output"] or 0))
                    h24_tot_cac = max(h24_tot_cac, int(r["today_cached"] or 0))
                    h24_tot_reqs = max(h24_tot_reqs, int(r["today_requests"] or 0))
                    h24_tot_usd = round(max(h24_tot_usd, float(r["today_cost_usd"] or 0.0)), 4)
                    h24_g_usd = round(h24_g_usd + extra_usd, 4)

            resolved_pool_usage["h24"] = {
                "gemini_usd": h24_g_usd,
                "third_party_usd": h24_tp_usd,
                "gemini_tokens": h24_g_tok,
                "third_party_tokens": h24_tp_tok,
            }

            fam_h5_tok += h5_tot_tok
            fam_h5_cost += h5_tot_usd
            fam_h5_g_usd += h5_g_usd
            fam_h5_tp_usd += h5_tp_usd
            fam_h24_tok += h24_tot_tok
            fam_h24_cost += h24_tot_usd
            fam_h24_reqs += h24_tot_reqs
            fam_h24_g_usd += h24_g_usd
            fam_h24_tp_usd += h24_tp_usd

            if is_online:
                online_count += 1
            if is_today_fresh:
                fam_today_tok += int(r["today_tokens"] or 0)
                fam_today_cost += float(r["today_cost_usd"] or 0.0)
                fam_today_reqs += int(r["today_requests"] or 0)
                if isinstance(hourly_today, list):
                    for hp in hourly_today:
                        if not isinstance(hp, dict):
                            continue
                        try:
                            h_idx = int(str(hp.get("hour", ""))[:2])
                        except Exception:
                            continue
                        if 0 <= h_idx < 24:
                            hourly_merge[h_idx]["total_tokens"] += to_int(hp.get("total_tokens"))
                            hourly_merge[h_idx]["cost_usd"] += to_num(hp.get("cost_usd"))
                            hourly_merge[h_idx]["requests"] += to_int(hp.get("requests"))

            # 近 7 / 30 天：当日已同步的成员信任上报值；跨日未上线的成员按服务器日期从逐日明细重算，
            # 避免几天前的陈旧高位一直计入家庭合计
            has_daily = isinstance(daily, list) and len(daily) > 0
            win7 = sum_daily_window(daily, cn_now, 7)
            win30 = sum_daily_window(daily, cn_now, 30)
            if is_today_fresh or not has_daily:
                g7, tp7 = pool_pair(raw_pool_usage.get("d7"))
                g30, tp30 = pool_pair(raw_pool_usage.get("d30"))
                m_d7 = {
                    "total_tokens": int(r["d7_tokens"] or 0),
                    "cost_usd": float(r["d7_cost_usd"] or 0.0),
                    "requests": int(r["d7_requests"] or 0),
                    "gemini_usd": g7 if (g7 + tp7) > 0 else win7["gemini_usd"],
                    "third_party_usd": tp7 if (g7 + tp7) > 0 else win7["third_party_usd"],
                }
                m_d30 = {
                    "total_tokens": int(r["d30_tokens"] or 0),
                    "cost_usd": float(r["d30_cost_usd"] or 0.0),
                    "requests": int(r["d30_requests"] or 0),
                    "gemini_usd": g30 if (g30 + tp30) > 0 else win30["gemini_usd"],
                    "third_party_usd": tp30 if (g30 + tp30) > 0 else win30["third_party_usd"],
                }
            else:
                m_d7 = win7
                m_d30 = win30
            if is_today_fresh:
                td_g_usd, td_tp_usd = pool_pair(raw_pool_usage.get("today"))
                if td_g_usd + td_tp_usd <= 0:
                    td_g_usd = round(float(r["today_cost_usd"] or 0.0), 4)
            else:
                td_g_usd, td_tp_usd = 0.0, 0.0

            fam_d7_tok += m_d7["total_tokens"]
            fam_d7_cost += m_d7["cost_usd"]
            fam_d30_tok += m_d30["total_tokens"]
            fam_d30_cost += m_d30["cost_usd"]

            for d in daily if isinstance(daily, list) else []:
                if not isinstance(d, dict) or not d.get("date"):
                    continue
                dk = str(d["date"])
                cur = daily_merge.setdefault(dk, {"date": dk, "total_tokens": 0, "cost_usd": 0.0, "requests": 0})
                cur["total_tokens"] += to_int(d.get("total_tokens"))
                cur["cost_usd"] += to_num(d.get("cost_usd"))
                cur["requests"] += to_int(d.get("requests"))

            for m in models if isinstance(models, list) else []:
                if not isinstance(m, dict):
                    continue
                mk = clamp_str(m.get("display_name") or m.get("model"), 64)
                if not mk:
                    continue
                cur = model_merge.setdefault(mk, {"model": mk, "total_tokens": 0, "cost_usd": 0.0, "requests": 0})
                cur["total_tokens"] += to_int(m.get("total_tokens"))
                cur["cost_usd"] += to_num(m.get("cost_usd"))
                cur["requests"] += to_int(m.get("requests"))

            display_name = (
                (r["alias"] or "").strip()
                or (r["reported_name"] or "").strip()
                or (r["hostname"] or "").strip()
                or (r["username"] or "").strip()
                or r["device_id"][:12]
            )
            members.append(
                {
                    "device_id": r["device_id"],
                    "display_name": display_name,
                    "alias": r["alias"] or "",
                    "reported_name": r["reported_name"] or "",
                    "hostname": r["hostname"] or "",
                    "username": r["username"] or "",
                    "client_version": r["client_version"] or "",
                    "app_sources": [s for s in (r["app_sources"] or "").split(",") if s],
                    "today_date": r["today_date"] or "",
                    "is_today_fresh": is_today_fresh,
                    "is_online": is_online,
                    "today": {
                        "total_tokens": int(r["today_tokens"] or 0),
                        "input_tokens": int(r["today_input"] or 0),
                        "output_tokens": int(r["today_output"] or 0),
                        "cached_tokens": int(r["today_cached"] or 0),
                        "requests": int(r["today_requests"] or 0),
                        "cost_usd": float(r["today_cost_usd"] or 0.0),
                        "gemini_usd": td_g_usd,
                        "third_party_usd": td_tp_usd,
                    },
                    "d7": m_d7,
                    "d30": m_d30,
                    "h5": {
                        "total_tokens": h5_tot_tok,
                        "cost_usd": h5_tot_usd,
                        "requests": h5_tot_reqs,
                        "gemini_usd": h5_g_usd,
                        "third_party_usd": h5_tp_usd,
                    },
                    "h24": {
                        "total_tokens": h24_tot_tok,
                        "input_tokens": h24_tot_inp,
                        "output_tokens": h24_tot_out,
                        "cached_tokens": h24_tot_cac,
                        "requests": h24_tot_reqs,
                        "cost_usd": h24_tot_usd,
                        "gemini_usd": h24_g_usd,
                        "third_party_usd": h24_tp_usd,
                    },
                    "pool_usage": resolved_pool_usage,
                    "cli_available": bool(r["cli_available"]),
                    "tamper_count": int(r["tamper_count"] or 0),
                    "tamper_note": str(r["tamper_note"] or ""),
                    "tamper_at": int(r["tamper_at"] or 0),
                    "quota": quota,
                    "models": models if isinstance(models, list) else [],
                    "daily": daily if isinstance(daily, list) else [],
                    "hourly_today": hourly_today if isinstance(hourly_today, list) else [],
                    "recent_timeline": recent_timeline if isinstance(recent_timeline, list) else [],
                    "recent_events": events_by_dev.get(r["device_id"], []),
                    "last_sync_at": int(r["last_sync_at"] or 0),
                    "created_at": int(r["created_at"] or 0),
                }
            )

        family_daily = []
        for i in range(13, -1, -1):
            dk = (cn_now - timedelta(days=i)).strftime("%Y-%m-%d")
            cur = daily_merge.get(dk, {"total_tokens": 0, "cost_usd": 0.0, "requests": 0})
            family_daily.append(
                {
                    "date": dk,
                    "label": dk[5:],
                    "total_tokens": cur["total_tokens"],
                    "cost_usd": round(cur["cost_usd"], 4),
                    "requests": cur["requests"],
                }
            )

        for h in hourly_merge:
            h["cost_usd"] = round(h["cost_usd"], 4)

        family_models = sorted(model_merge.values(), key=lambda x: x["total_tokens"], reverse=True)[:8]
        for m in family_models:
            m["cost_usd"] = round(m["cost_usd"], 4)

        return (
            {
                "ok": True,
                "server_ts": ts,
                "cn_date": cn_date,
                "quota_basis": quota_basis,
                "announcement": announcement,
                "summary": {
                    "member_count": len(members),
                    "online_count": online_count,
                    "today_tokens": fam_today_tok,
                    "today_cost_usd": round(fam_today_cost, 4),
                    "today_requests": fam_today_reqs,
                    "d7_tokens": fam_d7_tok,
                    "d7_cost_usd": round(fam_d7_cost, 4),
                    "d30_tokens": fam_d30_tok,
                    "d30_cost_usd": round(fam_d30_cost, 4),
                    "h5_tokens": fam_h5_tok,
                    "h5_cost_usd": round(fam_h5_cost, 4),
                    "h5_gemini_usd": round(fam_h5_g_usd, 4),
                    "h5_third_party_usd": round(fam_h5_tp_usd, 4),
                    "h24_tokens": fam_h24_tok,
                    "h24_cost_usd": round(fam_h24_cost, 4),
                    "h24_requests": fam_h24_reqs,
                    "h24_gemini_usd": round(fam_h24_g_usd, 4),
                    "h24_third_party_usd": round(fam_h24_tp_usd, 4),
                },
                "family_daily": family_daily,
                "family_hourly_today": hourly_merge,
                "family_models": family_models,
                "members": members,
            }
        )

    def handle_update_settings(self):
        if not self.is_admin_authed():
            self.send_json({"ok": False, "error": "管理员口令不正确"}, 401)
            return
        raw = self.read_raw_body()
        try:
            body = json.loads(raw.decode("utf-8")) if raw else None
        except Exception:
            body = None
        if not isinstance(body, dict):
            self.send_json({"ok": False, "error": "无效 JSON"}, 400)
            return
        with DB_LOCK:
            conn = get_conn()
            try:
                cur = load_quota_basis(conn)
                g_weekly = max(10.0, round(to_num(body.get("gemini_weekly_usd"), cur["gemini_weekly_usd"]), 2))
                tp_weekly = max(1.0, round(to_num(body.get("third_party_weekly_usd"), cur["third_party_weekly_usd"]), 2))
                if body.get("gemini_5h_usd") is not None:
                    g_5h = max(5.0, round(to_num(body.get("gemini_5h_usd"), cur["gemini_5h_usd"]), 2))
                elif abs(g_weekly - cur["gemini_weekly_usd"]) < 0.01:
                    g_5h = cur["gemini_5h_usd"]
                else:
                    g_5h = derive_5h_usd(g_weekly, 1330.0, 370.0, 5.0)
                if body.get("third_party_5h_usd") is not None:
                    tp_5h = max(0.5, round(to_num(body.get("third_party_5h_usd"), cur["third_party_5h_usd"]), 2))
                elif abs(tp_weekly - cur["third_party_weekly_usd"]) < 0.01:
                    tp_5h = cur["third_party_5h_usd"]
                else:
                    tp_5h = derive_5h_usd(tp_weekly, 45.0, 12.5, 0.5)
                basis = {
                    "plan_label": clamp_str(body.get("plan_label") or cur["plan_label"] or "Ultra 20x", 32) or "Ultra 20x",
                    "gemini_5h_usd": g_5h,
                    "gemini_weekly_usd": g_weekly,
                    "third_party_5h_usd": tp_5h,
                    "third_party_weekly_usd": tp_weekly,
                }
                conn.execute(
                    """
                    INSERT INTO settings (key, value) VALUES ('quota_basis', ?)
                    ON CONFLICT(key) DO UPDATE SET value = excluded.value
                    """,
                    (json.dumps(basis, ensure_ascii=False),),
                )
                conn.commit()
            finally:
                conn.close()
        self.send_json({"ok": True, "quota_basis": basis})

    def handle_update_announcement(self):
        if not self.is_admin_authed():
            self.send_json({"ok": False, "error": "管理员口令不正确"}, 401)
            return
        raw = self.read_raw_body()
        try:
            body = json.loads(raw.decode("utf-8")) if raw else None
        except Exception:
            body = None
        if not isinstance(body, dict):
            self.send_json({"ok": False, "error": "无效 JSON"}, 400)
            return
        ann = {"text": clean_announcement_text(body.get("text")), "updated_at": now_ms()}
        with DB_LOCK:
            conn = get_conn()
            try:
                conn.execute(
                    """
                    INSERT INTO settings (key, value) VALUES ('announcement', ?)
                    ON CONFLICT(key) DO UPDATE SET value = excluded.value
                    """,
                    (json.dumps(ann, ensure_ascii=False),),
                )
                conn.commit()
            finally:
                conn.close()
        self.send_json({"ok": True, "announcement": ann})

    def handle_clear_alert(self, device_id: str):
        if not self.is_admin_authed():
            self.send_json({"ok": False, "error": "管理员口令不正确"}, 401)
            return
        with DB_LOCK:
            conn = get_conn()
            try:
                conn.execute(
                    "UPDATE members SET tamper_count = 0, tamper_note = '', tamper_at = 0 WHERE device_id = ?",
                    (device_id,),
                )
                conn.commit()
            finally:
                conn.close()
        self.send_json({"ok": True, "device_id": device_id})

    def handle_patch_member(self, device_id: str):
        if not self.is_admin_authed():
            self.send_json({"ok": False, "error": "管理员口令不正确"}, 401)
            return
        raw = self.read_raw_body()
        try:
            body = json.loads(raw.decode("utf-8")) if raw else None
        except Exception:
            body = None
        if not isinstance(body, dict):
            self.send_json({"ok": False, "error": "无效 JSON"}, 400)
            return
        alias = clamp_str(body.get("alias"), 60)
        with DB_LOCK:
            conn = get_conn()
            try:
                conn.execute("UPDATE members SET alias = ? WHERE device_id = ?", (alias, device_id))
                conn.commit()
            finally:
                conn.close()
        self.send_json({"ok": True, "device_id": device_id, "alias": alias})

    def handle_delete_member(self, device_id: str):
        if not self.is_admin_authed():
            self.send_json({"ok": False, "error": "管理员口令不正确"}, 401)
            return
        with DB_LOCK:
            conn = get_conn()
            try:
                conn.execute("DELETE FROM members WHERE device_id = ?", (device_id,))
                conn.execute("DELETE FROM sync_events WHERE device_id = ?", (device_id,))
                conn.commit()
            finally:
                conn.close()
        self.send_json({"ok": True, "deleted": device_id})


def main():
    if not SIGN_SECRET or not ADMIN_PASS:
        raise SystemExit("缺少必需环境变量 SIGN_SECRET 或 ADMIN_PASS")
    init_db()
    threading.Thread(target=update_loop, name="update-loop", daemon=True).start()
    srv = ThreadingHTTPServer((HOST, PORT), PulseHandler)
    print(f"Cloud pulse server listening on http://{HOST}:{PORT}", flush=True)
    srv.serve_forever()


if __name__ == "__main__":
    main()
