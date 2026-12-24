<div align="center">

# HearthPulse · 炉边脉搏

家庭共享 AI 额度监测工具（Google Antigravity）：每个人看得到自己的用量，全家看得到同一份额度池。

<p>
  <a href="./README.md">English</a> | <b>简体中文</b>
</p>

> 与可插件交流 QQ 群：**979656243**

</div>

---

## 这是什么

几个人共用一份 AI 订阅（比如 Google AI Ultra 家庭组）时，谁把 5 小时额度或周额度用光了，往往说不清。HearthPulse 读取每台电脑本地的 Antigravity 日志，把 Token 用量折算成额度百分比，**只把汇总数字**同步到一个自托管的小型云端服务。家庭版和本地版还会读取本机 Grok Build 会话里的 `usage.json`，只统计 Token 与记录费用，不把 Grok 用量计入这份共享额度池。

| 组成 | 目录 | 作用 |
| :--- | :--- | :--- |
| **本地版（管理员）** | `desktop/` | 完整本地看板：Antigravity / Codex / Grok 用量、模型单价、家庭组管理、发布公告、生成邀请码 |
| **家庭版（成员）** | `family/client/` | 约 5 MB 的单文件免安装 exe：自己的 Antigravity 与 Grok 用量、全家排行、公告、一键更新 |
| **云端服务** | `family/cloud/` | 零依赖 Python 3.12 + SQLite：签名同步接口、管理网页、更新镜像 |

## 主要特性

- **隐私优先**：只上传 Token 数、费用估算和模型占比，绝不读取或上传对话正文、代码与文件路径；成员之间只看得到彼此的显示名称和汇总用量。
- **防篡改同步**：每次上报都带时间戳与随机数并做 HMAC-SHA256 签名（防重放），同日用量保留高水位。
- **家庭视图**：5 小时 / 24 小时 / 今日 / 7 天 / 30 天合计，成员排行与额度占比，近 14 天趋势，主力模型。
- **公告**：管理员在本地版里写公告，成员下次同步就能看到。
- **一键更新**：云端服务自动镜像最新的 GitHub Release，成员点「立即更新」，客户端校验 SHA-256 后原地替换并重启，不用再一个个发安装包。
- **邀请码接入**：公开版本不含任何密钥。成员第一次粘贴 `HP1.` 开头的邀请码即可，之后更新也不会丢失。

## 快速开始

### 1. 部署云端服务

```bash
# 任意装有 Python 3.12 的 Linux 主机
cp family/cloud/.env.example .env      # 填写 SIGN_SECRET / ADMIN_PASS / SYNC_PATH
python3 family/cloud/server.py         # 监听 127.0.0.1:8788，前面用 nginx / caddy 套 HTTPS
```

systemd 示例见 `family/cloud/hearthpulse.service.example`。

### 2. 管理员：本地版

编译 `desktop/`，打开「家庭组」页面，填写云端地址与管理员口令，点「复制家人邀请码」。

### 3. 成员：家庭版

从 [Releases](../../releases) 下载 `YukeAgyPulse.exe`，打开「设置 → 接入家庭组」粘贴邀请码即可。小技巧：把文件改名为 `算力脉搏-小明.exe`，会自动识别显示名称。

## 从源码编译

需要 Windows 10/11、Rust（stable，MSVC 工具链）与 WebView2 运行时。

```powershell
# 家庭版（通用版，不内嵌任何密钥）
cd family/client/src-tauri; cargo build --release

# 本地版
cd desktop/src-tauri; cargo build --release
```

可选的私有分发：编译家庭版前设置 `YUKE_CLOUD_URL`、`YUKE_SYNC_PATH`、`YUKE_SIGN_SECRET` 环境变量，会把接入配置混淆后封进程序，成员无需邀请码。

## 发布新版本

1. 修改 `family/client/src-tauri/Cargo.toml` 与 `tauri.conf.json` 中的 `version`。
2. 编译后创建 GitHub Release，标签为 `vX.Y.Z`，附件文件名必须是 `YukeAgyPulse.exe`。
3. 云端每 30 分钟检查一次最新 Release（也可带管理员口令调用 `POST /api/update/refresh` 立即刷新），成员下次同步就会看到更新提示。

## 交流与反馈

- 与可插件交流 QQ 群：**979656243**
- 欢迎提交 Issue 与 Pull Request。

## 许可证

[MIT](./LICENSE) © YUKE · DeepLeap
