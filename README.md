<div align="center">

# HearthPulse

Family-shared AI quota monitor for Google Antigravity — every member sees their own usage, the whole family sees the shared pool.

<p>
  <b>English</b> | <a href="./README.zh-CN.md">简体中文</a>
</p>

<p>
  <img src="https://img.shields.io/badge/Windows-10%2F11-0D0D0D?style=flat-square&labelColor=0D0D0D&color=48D6C3" alt="Windows" />
  <img src="https://img.shields.io/badge/Rust-Tauri_v2-0D0D0D?style=flat-square&labelColor=0D0D0D&color=38BDF8" alt="Tauri" />
  <img src="https://img.shields.io/badge/Cloud-Python_3.12_%2B_SQLite-0D0D0D?style=flat-square&labelColor=0D0D0D&color=B8F5A0" alt="Python" />
</p>

> Community (QQ group): **979656243**

</div>

---

## What it is

When several people share one AI subscription (for example a Google AI Ultra family plan), nobody knows who burned the 5-hour or weekly quota. HearthPulse reads each machine's local Antigravity logs, converts token usage into quota percentages, and syncs **aggregated numbers only** to a small self-hosted cloud service. The family client and desktop app also read local Grok Build `usage.json` token records. Those Grok totals stay on the machine and are not added to the shared Antigravity quota pool.

| Part | Path | Role |
| :--- | :--- | :--- |
| **Desktop (owner)** | `desktop/` | Full local dashboard: Antigravity / Codex / Grok usage, pricing catalog, family admin panel, announcements, invite codes |
| **Family client** | `family/client/` | Portable single-file `.exe` (~5 MB) for members: own Antigravity and Grok usage, family ranking, announcements, one-click self-update |
| **Cloud service** | `family/cloud/` | Zero-dependency Python 3.12 + SQLite server: signed sync endpoint, admin dashboard, update mirror |

## Highlights

- **Privacy first** — only token counts, cost estimates and model shares are uploaded. Never prompts, code or file paths. Members only see each other's display names and totals.
- **Tamper-resistant sync** — every report is HMAC-SHA256 signed with timestamp + nonce (replay protection); same-day usage keeps a high-water mark.
- **Family view** — 5h / 24h / today / 7d / 30d totals, member ranking with quota percentages, 14-day trend, top models.
- **Announcements** — the owner writes a notice in the desktop app; every member sees it on their next sync.
- **One-click update** — the cloud service mirrors the latest GitHub Release; members click *Update* and the client verifies SHA-256, replaces itself in place and restarts.
- **Invite codes** — the public build contains no secrets. Members paste an `HP1.` invite code once; it is stored locally and survives updates.

## Quick start

### 1. Deploy the cloud service

```bash
# on any Linux host with Python 3.12
cp family/cloud/.env.example .env      # fill SIGN_SECRET / ADMIN_PASS / SYNC_PATH
python3 family/cloud/server.py         # listens on 127.0.0.1:8788, put it behind HTTPS (nginx / caddy)
```

A systemd unit example lives in `family/cloud/hearthpulse.service.example`.

### 2. Owner: desktop app

Build `desktop/` (see below), open the **Family** page, fill in the cloud URL and admin password, then click **Copy invite code**.

### 3. Members: family client

Download `YukeAgyPulse.exe` from [Releases](../../releases), run it, open **Settings → Join family** and paste the invite code. Tip: rename the file to `Pulse-Alice.exe` and the display name is picked up automatically.

## Build from source

Requirements: Windows 10/11, Rust (stable, MSVC), WebView2 runtime.

```powershell
# family client (generic build, no embedded secrets)
cd family/client/src-tauri; cargo build --release

# desktop app
cd desktop/src-tauri; cargo build --release
```

Optional private build: set `YUKE_CLOUD_URL`, `YUKE_SYNC_PATH`, `YUKE_SIGN_SECRET` before building the family client to seal the connection settings into the binary (obfuscated), so members don't need an invite code.

## Publishing an update

1. Bump `version` in `family/client/src-tauri/Cargo.toml` and `tauri.conf.json`.
2. Build and create a GitHub Release whose tag is `vX.Y.Z` with the asset named exactly `YukeAgyPulse.exe`.
3. The cloud service polls the latest release every 30 minutes (or `POST /api/update/refresh` with the admin password) and members see the update on their next sync.

## Community & feedback

- QQ group: **979656243**
- Issues and pull requests are welcome.

## License

[MIT](./LICENSE) © YUKE · DeepLeap
