#![allow(dead_code)]

mod codex;
mod crypto;
mod dsh;
mod family;
mod grok;
mod pricing;
mod telemetry;

use chrono::{Local, TimeZone};
use family::{FamilyConfigPublic, FamilyOverviewEnvelope, FamilyService, FamilySyncStatus};
use pricing::{ModelPrice, PricingCatalogResponse, PricingEngine};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{
    Emitter, LogicalPosition, LogicalSize, Manager, RunEvent, Size, State, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder,
};
use telemetry::{
    AntigravityQuotaStatus, LiveSnapshot, RequestLedgerPage, TelemetryEngine, UsageSummary,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const SINGLE_INSTANCE_ADDR: &str = "127.0.0.1:47631";
static ALLOW_EXIT: AtomicBool = AtomicBool::new(false);
static WIDGET_CREATING: AtomicBool = AtomicBool::new(false);
static DASHBOARD_CREATING: AtomicBool = AtomicBool::new(false);

struct FlagGuard(&'static AtomicBool);

impl FlagGuard {
    fn try_acquire(flag: &'static AtomicBool) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| Self(flag))
    }
}

impl Drop for FlagGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LaunchMode {
    Daemon,
    Widget,
    Dashboard(Option<String>),
    Quit,
}

fn parse_launch_mode() -> LaunchMode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--quit" || a == "/exit") {
        return LaunchMode::Quit;
    }
    if args.iter().any(|a| a == "--daemon") {
        return LaunchMode::Daemon;
    }
    if args.iter().any(|a| a == "--dashboard-live") {
        return LaunchMode::Dashboard(Some("live".to_string()));
    }
    if args.iter().any(|a| a == "--dashboard") {
        let view = args
            .iter()
            .find_map(|a| a.strip_prefix("--view=").map(|s| s.to_string()));
        return LaunchMode::Dashboard(view);
    }
    // `--widget` 或无参数启动默认打开悬浮微仪
    LaunchMode::Widget
}

struct EngineBundle {
    telemetry: TelemetryEngine,
    pricing: PricingEngine,
}

struct AppState {
    bundle: Arc<Mutex<EngineBundle>>,
    family: Arc<Mutex<FamilyService>>,
    shared_cli_quota: Arc<RwLock<Option<AntigravityQuotaStatus>>>,
    shared_wb_overlay: Arc<RwLock<Option<dsh::WorkBuddyCliOverlay>>>,
    data_dir: PathBuf,
}

fn resolve_data_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let low = dir.to_string_lossy().to_lowercase();
            if !low.contains(r"\target\") {
                return dir.join("data");
            }
        }
    }
    let fallback = PathBuf::from(r"D:\AI\APP\Yuke\yuke-agent-pulse\data");
    if fallback.parent().map(|p| p.exists()).unwrap_or(false) {
        return fallback;
    }
    std::env::var("APPDATA")
        .map(|a| PathBuf::from(a).join("Yuke").join("agent-pulse"))
        .unwrap_or_else(|_| PathBuf::from("data"))
}

fn send_single_instance_cmd(cmd: &str, expect_ack: bool) -> bool {
    let Ok(addr) = SINGLE_INSTANCE_ADDR.parse() else {
        return false;
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(600)) else {
        return false;
    };
    let _ = stream.set_write_timeout(Some(Duration::from_millis(600)));
    let _ = stream.set_read_timeout(Some(Duration::from_millis(800)));
    if stream.write_all(cmd.as_bytes()).is_err() || stream.flush().is_err() {
        return false;
    }
    if !expect_ack {
        return true;
    }
    let mut reply = String::new();
    let mut reader = BufReader::new(&stream);
    let _ = reader.read_line(&mut reply);
    reply.trim() == "ok"
}

/// 校验 PID 确实属于算力脉搏自身，防止 pulse.pid 残留后 PID 被其他程序复用时误杀
fn pid_belongs_to_pulse(pid: u32) -> bool {
    let exe_name = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|s| s.to_string_lossy().to_lowercase()))
        .unwrap_or_else(|| "yukeagentpulse.exe".to_string());
    Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| {
            let text = String::from_utf8_lossy(&o.stdout).to_lowercase();
            text.contains(&exe_name) || text.contains("yukeagentpulse")
        })
        .unwrap_or(false)
}

fn kill_by_pid_file(pid_file: &PathBuf) {
    if let Ok(text) = fs::read_to_string(pid_file) {
        if let Ok(pid) = text.trim().parse::<u32>() {
            if pid > 0 && pid != std::process::id() && pid_belongs_to_pulse(pid) {
                let _ = Command::new("taskkill")
                    .args(["/PID", &pid.to_string(), "/F"])
                    .creation_flags(CREATE_NO_WINDOW)
                    .output();
            }
        }
    }
    let _ = fs::remove_file(pid_file);
}

fn handle_cli_flags(data_dir: &PathBuf, mode: &LaunchMode) -> Option<TcpListener> {
    let pid_file = data_dir.join("pulse.pid");
    if matches!(mode, LaunchMode::Quit) {
        // 优先经由 127.0.0.1:47631 优雅退出，等待端口释放；失败或超时再兜底按 pulse.pid 强制结束
        if send_single_instance_cmd("quit\n", true) {
            let deadline = Instant::now() + Duration::from_millis(1500);
            while Instant::now() < deadline {
                if let Ok(probe) = TcpListener::bind(SINGLE_INSTANCE_ADDR) {
                    drop(probe);
                    let _ = fs::remove_file(&pid_file);
                    return None;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        kill_by_pid_file(&pid_file);
        return None;
    }

    // 单实例锁：首次启动接管端口；已有实例则按命令模式路由
    match TcpListener::bind(SINGLE_INSTANCE_ADDR) {
        Ok(listener) => Some(listener),
        Err(_) => {
            match mode {
                LaunchMode::Daemon => {
                    // 无头守护幂等：已有实例运行时静默退出，绝不弹窗
                    return None;
                }
                LaunchMode::Widget => {
                    if send_single_instance_cmd("show_widget\n", false) {
                        return None;
                    }
                    restore_existing_window("算力脉搏");
                    None
                }
                LaunchMode::Dashboard(view) => {
                    let cmd = match view.as_deref() {
                        Some("live") => "show_dashboard_live\n".to_string(),
                        Some(v) if !v.is_empty() => format!("show_dashboard:{v}\n"),
                        _ => "show_dashboard\n".to_string(),
                    };
                    if send_single_instance_cmd(&cmd, false) {
                        return None;
                    }
                    restore_existing_window("算力脉搏 · 用量统计大盘");
                    None
                }
                LaunchMode::Quit => None,
            }
        }
    }
}

fn restore_existing_window(title: &str) {
    if let Some(hwnd) = find_existing_window(title) {
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                BringWindowToTop, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
            };
            ShowWindow(hwnd, SW_RESTORE);
            ShowWindow(hwnd, SW_SHOW);
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
        }
    }
}

fn bring_to_front(win: &WebviewWindow, restore: bool) {
    if let Ok(hwnd) = win.hwnd() {
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                BringWindowToTop, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
            };
            if restore {
                ShowWindow(hwnd.0, SW_RESTORE);
            }
            ShowWindow(hwnd.0, SW_SHOW);
            BringWindowToTop(hwnd.0);
            SetForegroundWindow(hwnd.0);
        }
    }
}

fn calc_widget_default_pos(app: &tauri::AppHandle) -> Option<(f64, f64)> {
    let mon = app.primary_monitor().ok().flatten()?;
    let scale = mon.scale_factor();
    let mon_pos = mon.position();
    let screen_w = mon.size().width as f64 / scale;
    let x = mon_pos.x as f64 / scale + (screen_w - 352.0 - 24.0).max(20.0);
    let y = mon_pos.y as f64 / scale + 74.0;
    Some((x, y))
}

fn reveal_widget(app: &tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("widget") {
        // 确保窗口在可见显示器范围内，避免被拖离屏幕后找不到
        if let (Ok(pos), Ok(Some(mon))) = (win.outer_position(), win.primary_monitor()) {
            let scale = mon.scale_factor();
            let mon_pos = mon.position();
            let mon_sz = mon.size();
            let out_of_bounds = pos.x < mon_pos.x - 240
                || pos.x > mon_pos.x + mon_sz.width as i32 - 80
                || pos.y < mon_pos.y - 40
                || pos.y > mon_pos.y + mon_sz.height as i32 - 60;
            if out_of_bounds {
                let screen_w = mon_sz.width as f64 / scale;
                let x = mon_pos.x as f64 / scale + (screen_w - 352.0 - 24.0).max(20.0);
                let y = mon_pos.y as f64 / scale + 74.0;
                let _ = win.set_position(LogicalPosition { x, y });
            }
        }
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_always_on_top(true);
        let _ = win.set_focus();
        let w = win.clone();
        let _ = app.run_on_main_thread(move || {
            bring_to_front(&w, false);
        });
        return;
    }

    let Some(_guard) = FlagGuard::try_acquire(&WIDGET_CREATING) else {
        return;
    };

    let mut builder = WebviewWindowBuilder::new(
        app,
        "widget",
        WebviewUrl::App(PathBuf::from("widget.html")),
    )
    .title("算力脉搏")
    .inner_size(352.0, 340.0)
    .resizable(false)
    .decorations(false)
    .transparent(true)
    .always_on_top(true)
    .shadow(false)
    .skip_taskbar(true)
    .visible(false);

    if let Some((x, y)) = calc_widget_default_pos(app) {
        builder = builder.position(x, y);
    }

    if let Ok(win) = builder.build() {
        let _ = win.set_skip_taskbar(true);
        let _ = win.show();
        let _ = win.set_always_on_top(true);
        let _ = win.set_focus();
        let w = win.clone();
        let _ = app.run_on_main_thread(move || {
            bring_to_front(&w, false);
        });
    }
}

fn close_widget(app: &tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("widget") {
        let _ = win.close();
    }
}

fn sanitize_dashboard_view(view: Option<&str>) -> Option<&'static str> {
    match view? {
        "usage" => Some("usage"),
        "live" => Some("live"),
        "ledger" => Some("ledger"),
        "family" => Some("family"),
        "pricing" => Some("pricing"),
        _ => None,
    }
}

fn reveal_dashboard(app: &tauri::AppHandle, view: Option<&str>) {
    let valid_view = sanitize_dashboard_view(view);
    if let Some(win) = app.get_webview_window("dashboard") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
        let w = win.clone();
        let _ = app.run_on_main_thread(move || {
            bring_to_front(&w, true);
        });
        if let Some(v) = valid_view {
            let _ = app.emit_to("dashboard", "pulse-switch-view", v);
        }
        return;
    }

    let Some(_guard) = FlagGuard::try_acquire(&DASHBOARD_CREATING) else {
        return;
    };

    let url = match valid_view {
        Some(v) if v != "usage" => format!("dashboard.html?view={v}"),
        _ => "dashboard.html".to_string(),
    };

    let builder = WebviewWindowBuilder::new(
        app,
        "dashboard",
        WebviewUrl::App(PathBuf::from(url)),
    )
    .title("算力脉搏 · 用量统计大盘")
    .inner_size(1120.0, 720.0)
    .min_inner_size(860.0, 560.0)
    .resizable(true)
    .decorations(true)
    .transparent(false)
    .always_on_top(false)
    .center()
    .visible(false);

    if let Ok(win) = builder.build() {
        let _ = win.show();
        let _ = win.set_focus();
        let w = win.clone();
        let _ = app.run_on_main_thread(move || {
            bring_to_front(&w, true);
        });
    }
}

fn trim_process_working_set() {
    unsafe {
        let h = windows_sys::Win32::System::Threading::GetCurrentProcess();
        let _ = windows_sys::Win32::System::Memory::SetProcessWorkingSetSizeEx(
            h,
            usize::MAX,
            usize::MAX,
            0,
        );
    }
}

fn request_graceful_exit(app: &tauri::AppHandle, data_dir: &PathBuf) {
    ALLOW_EXIT.store(true, Ordering::SeqCst);
    remove_pid(data_dir);
    for (_, win) in app.webview_windows() {
        let _ = win.close();
    }
    app.exit(0);
    // 兜底：若 0 窗口托盘事件循环未在 300ms 内退出主进程，安全结束进程释放句柄与 47631 端口
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(300));
        std::process::exit(0);
    });
}

fn find_existing_window(title: &str) -> Option<windows_sys::Win32::Foundation::HWND> {
    let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let hwnd = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::FindWindowW(std::ptr::null(), wide.as_ptr())
    };
    if hwnd.is_null() {
        None
    } else {
        Some(hwnd)
    }
}

fn write_pid(data_dir: &PathBuf) {
    let _ = fs::create_dir_all(data_dir);
    let _ = fs::write(data_dir.join("pulse.pid"), std::process::id().to_string());
}

fn remove_pid(data_dir: &PathBuf) {
    let p = data_dir.join("pulse.pid");
    if let Ok(t) = fs::read_to_string(&p) {
        if t.trim() == std::process::id().to_string() {
            let _ = fs::remove_file(&p);
        }
    }
}

#[tauri::command]
async fn get_live_snapshot(state: State<'_, AppState>) -> Result<LiveSnapshot, String> {
    let bundle = Arc::clone(&state.bundle);
    tauri::async_runtime::spawn_blocking(move || {
        let mut guard = bundle.lock().map_err(|e| e.to_string())?;
        let EngineBundle { telemetry, pricing } = &mut *guard;
        Ok(telemetry.build_live_snapshot(pricing))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn get_usage_summary(
    state: State<'_, AppState>,
    scope: String,
    range: String,
    bot_id: String,
    force: bool,
) -> Result<UsageSummary, String> {
    let bundle = Arc::clone(&state.bundle);
    let cli_quota = state
        .shared_cli_quota
        .read()
        .ok()
        .and_then(|g| g.clone());
    let wb_overlay = state
        .shared_wb_overlay
        .read()
        .ok()
        .and_then(|g| g.clone());
    tauri::async_runtime::spawn_blocking(move || {
        let mut guard = bundle.lock().map_err(|e| e.to_string())?;
        let EngineBundle { telemetry, pricing } = &mut *guard;
        Ok(telemetry.get_usage_summary(
            pricing,
            &scope,
            &range,
            &bot_id,
            force,
            cli_quota.as_ref(),
            wb_overlay.as_ref(),
        ))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn refresh_workbuddy_quota(
    state: State<'_, AppState>,
) -> Result<dsh::WorkBuddyQuotaStatus, String> {
    let shared_wb_overlay = Arc::clone(&state.shared_wb_overlay);
    tauri::async_runtime::spawn_blocking(move || {
        let dsh_home = dsh::detect_dsh_home();
        let overlay = dsh::refresh_workbuddy_quota_via_cli(&dsh_home)?;
        if let Ok(mut w) = shared_wb_overlay.write() {
            *w = Some(overlay.clone());
        }
        Ok(dsh::read_workbuddy_quota(&dsh_home, Some(&overlay)))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn get_request_ledger(
    state: State<'_, AppState>,
    scope: String,
    range: String,
    bot_id: String,
    query: String,
    limit: usize,
    offset: usize,
) -> Result<RequestLedgerPage, String> {
    let bundle = Arc::clone(&state.bundle);
    tauri::async_runtime::spawn_blocking(move || {
        let mut guard = bundle.lock().map_err(|e| e.to_string())?;
        let EngineBundle { telemetry, pricing } = &mut *guard;
        Ok(telemetry.get_request_ledger(pricing, &scope, &range, &bot_id, &query, limit, offset))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn get_pricing_catalog(state: State<'_, AppState>) -> Result<PricingCatalogResponse, String> {
    let bundle = Arc::clone(&state.bundle);
    tauri::async_runtime::spawn_blocking(move || {
        let mut guard = bundle.lock().map_err(|e| e.to_string())?;
        let EngineBundle { telemetry, pricing } = &mut *guard;
        telemetry.ensure_analytics(pricing, false);
        let observed = telemetry.observed_models();
        Ok(pricing.list_catalog(&observed))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn save_custom_price(
    state: State<'_, AppState>,
    model: String,
    input: f64,
    output: f64,
    cached: f64,
) -> Result<ModelPrice, String> {
    let bundle = Arc::clone(&state.bundle);
    tauri::async_runtime::spawn_blocking(move || {
        let mut guard = bundle.lock().map_err(|e| e.to_string())?;
        let saved = guard.pricing.save_custom(&model, input, output, cached)?;
        guard.telemetry.invalidate();
        Ok(saved)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn reset_custom_price(state: State<'_, AppState>, model: String) -> Result<(), String> {
    let bundle = Arc::clone(&state.bundle);
    tauri::async_runtime::spawn_blocking(move || {
        let mut guard = bundle.lock().map_err(|e| e.to_string())?;
        guard.pricing.reset_custom(&model)?;
        guard.telemetry.invalidate();
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn refresh_all(state: State<'_, AppState>) -> Result<LiveSnapshot, String> {
    let bundle = Arc::clone(&state.bundle);
    tauri::async_runtime::spawn_blocking(move || {
        let mut guard = bundle.lock().map_err(|e| e.to_string())?;
        let EngineBundle { telemetry, pricing } = &mut *guard;
        telemetry.invalidate();
        telemetry.ensure_analytics(pricing, true);
        Ok(telemetry.build_live_snapshot(pricing))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn set_widget_collapsed(app: tauri::AppHandle, collapsed: bool) -> Result<(), String> {
    if let Some(win) = app.get_webview_window("widget") {
        let h = if collapsed { 104.0 } else { 340.0 };
        win.set_size(Size::Logical(LogicalSize {
            width: 352.0,
            height: h,
        }))
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn set_widget_always_on_top(app: tauri::AppHandle, on_top: bool) -> Result<(), String> {
    if let Some(win) = app.get_webview_window("widget") {
        win.set_always_on_top(on_top).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn hide_widget(app: tauri::AppHandle) -> Result<(), String> {
    let handle = app.clone();
    app.run_on_main_thread(move || {
        close_widget(&handle);
    })
    .map_err(|e| e.to_string())?;
    Ok(())
}

// 必须为 async 命令并在独立阻塞线程创建 WebView2，避免 Windows WebMessageReceived 重入死锁导致白屏无法关闭
#[tauri::command]
async fn show_widget(app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        reveal_widget(&app);
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
async fn open_dashboard(app: tauri::AppHandle, view: Option<String>) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        reveal_dashboard(&app, view.as_deref());
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
fn sync_theme(app: tauri::AppHandle, theme: String) -> Result<(), String> {
    let _ = app.emit("pulse-theme", theme);
    Ok(())
}

#[tauri::command]
async fn export_report(
    state: State<'_, AppState>,
    format: String,
    scope: String,
    range: String,
    bot_id: String,
) -> Result<String, String> {
    let bundle = Arc::clone(&state.bundle);
    let data_dir = state.data_dir.clone();
    let wb_overlay = state
        .shared_wb_overlay
        .read()
        .ok()
        .and_then(|g| g.clone());
    tauri::async_runtime::spawn_blocking(move || {
        let (summary, ledger) = {
            let mut guard = bundle.lock().map_err(|e| e.to_string())?;
            let EngineBundle { telemetry, pricing } = &mut *guard;
            let s = telemetry.get_usage_summary(
                pricing,
                &scope,
                &range,
                &bot_id,
                false,
                None,
                wb_overlay.as_ref(),
            );
            let l = telemetry.get_request_ledger(pricing, &scope, &range, &bot_id, "", 50_000, 0);
            (s, l)
        };

        let home = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".to_string());
        let downloads = PathBuf::from(&home).join("Downloads");
        let out_dir = if downloads.exists() {
            downloads
        } else {
            data_dir
        };
        let _ = fs::create_dir_all(&out_dir);
        let stamp = Local::now().format("%Y%m%d-%H%M%S");
        let ext = if format.eq_ignore_ascii_case("json") {
            "json"
        } else {
            "csv"
        };
        let out_path = out_dir.join(format!("yuke-agent-pulse-{scope}-{range}-{stamp}.{ext}"));

        if ext == "json" {
            let payload = serde_json::json!({
                "summary": summary,
                "requests": ledger.items,
            });
            let text = serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?;
            fs::write(&out_path, text).map_err(|e| e.to_string())?;
        } else {
            let mut lines = Vec::with_capacity(ledger.items.len() + 1);
            lines.push("\u{FEFF}时间,归属,智能体,引擎,模型,输入Token,缓存读取Token,输出Token,总Token,速率(tok/s),首字延迟(ms),估算费用(USD),会话".to_string());
            for r in &ledger.items {
                let t_str = Local
                    .timestamp_millis_opt(r.ts_ms)
                    .single()
                    .map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string())
                    .unwrap_or_default();
                let scope_zh = if r.scope == "tarobird" { "TaroBird" } else { "独立引擎" };
                let tps_str = r.tps.map(|v| format!("{v:.1}")).unwrap_or_default();
                let ttft_str = r.ttft_ms.map(|v| v.to_string()).unwrap_or_default();
                lines.push(format!(
                    "{},{},{},{},{},{},{},{},{},{},{},{:.6},{}",
                    csv_esc(&t_str),
                    scope_zh,
                    csv_esc(&r.bot_name),
                    csv_esc(&r.engine),
                    csv_esc(&r.model),
                    r.input_tokens,
                    r.cached_tokens,
                    r.output_tokens,
                    r.total_tokens,
                    tps_str,
                    ttft_str,
                    r.cost_usd,
                    csv_esc(&r.title),
                ));
            }
            fs::write(&out_path, lines.join("\r\n")).map_err(|e| e.to_string())?;
        }

        let path_str = out_path.to_string_lossy().to_string();
        let _ = Command::new("explorer")
            .arg(format!("/select,{path_str}"))
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
        Ok(path_str)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn run_family_sync_cycle(
    family: &Arc<Mutex<FamilyService>>,
    shared_cli_quota: &Arc<RwLock<Option<AntigravityQuotaStatus>>>,
    force_quota: bool,
    force_sync: bool,
) -> Result<FamilySyncStatus, String> {
    let (cli_quota, job_opt, status_after_prepare) = {
        let mut guard = family.lock().map_err(|e| e.to_string())?;
        guard.prepare_sync(force_quota, force_sync)
    };
    if let Some(q) = cli_quota {
        if let Ok(mut w) = shared_cli_quota.write() {
            *w = Some(q);
        }
    }
    let Some(job) = job_opt else {
        return Ok(status_after_prepare);
    };
    let fp = job.fingerprint.clone();
    // 网络请求在互斥锁外执行，避免阻塞前台界面查询
    let res = family::execute_sync_job(&job);
    let mut guard = family.lock().map_err(|e| e.to_string())?;
    Ok(guard.apply_sync_result(fp, res))
}

#[tauri::command]
async fn get_family_config(state: State<'_, AppState>) -> Result<FamilyConfigPublic, String> {
    let family = Arc::clone(&state.family);
    tauri::async_runtime::spawn_blocking(move || {
        let guard = family.lock().map_err(|e| e.to_string())?;
        Ok(guard.public_config())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn save_family_config(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    cloud_url: String,
    admin_pass: Option<String>,
    clear_pass: Option<bool>,
    sync_enabled: bool,
    member_name: String,
) -> Result<FamilyConfigPublic, String> {
    let family = Arc::clone(&state.family);
    let pub_cfg = tauri::async_runtime::spawn_blocking(move || {
        let mut guard = family.lock().map_err(|e| e.to_string())?;
        guard.save_config(cloud_url, admin_pass, clear_pass, sync_enabled, member_name)
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = app.emit_to("dashboard", "pulse-family-sync", &pub_cfg.sync_status);
    Ok(pub_cfg)
}

#[tauri::command]
async fn get_family_overview(state: State<'_, AppState>) -> Result<FamilyOverviewEnvelope, String> {
    let family = Arc::clone(&state.family);
    tauri::async_runtime::spawn_blocking(move || {
        let (cfg, pub_cfg) = {
            let guard = family.lock().map_err(|e| e.to_string())?;
            (guard.config_snapshot(), guard.public_config())
        };
        let overview = family::fetch_overview(&cfg)?;
        Ok(FamilyOverviewEnvelope {
            overview,
            local_device_id: pub_cfg.device_id.clone(),
            sync: pub_cfg.sync_status.clone(),
            config: pub_cfg,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn sync_family_now(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<FamilySyncStatus, String> {
    let family = Arc::clone(&state.family);
    let shared_cli_quota = Arc::clone(&state.shared_cli_quota);
    let status = tauri::async_runtime::spawn_blocking(move || {
        run_family_sync_cycle(&family, &shared_cli_quota, true, true)
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = app.emit_to("dashboard", "pulse-family-sync", &status);
    Ok(status)
}

#[tauri::command]
async fn rename_family_member(
    state: State<'_, AppState>,
    device_id: String,
    alias: String,
) -> Result<serde_json::Value, String> {
    let family = Arc::clone(&state.family);
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = {
            let guard = family.lock().map_err(|e| e.to_string())?;
            guard.config_snapshot()
        };
        family::rename_member(&cfg, &device_id, &alias)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn delete_family_member(
    state: State<'_, AppState>,
    device_id: String,
) -> Result<serde_json::Value, String> {
    let family = Arc::clone(&state.family);
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = {
            let guard = family.lock().map_err(|e| e.to_string())?;
            guard.config_snapshot()
        };
        family::delete_member(&cfg, &device_id)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn clear_family_alert(
    state: State<'_, AppState>,
    device_id: String,
) -> Result<serde_json::Value, String> {
    let family = Arc::clone(&state.family);
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = {
            let guard = family.lock().map_err(|e| e.to_string())?;
            guard.config_snapshot()
        };
        family::clear_member_alert(&cfg, &device_id)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn get_family_invite_code(state: State<'_, AppState>) -> Result<String, String> {
    let cfg = {
        let guard = state.family.lock().map_err(|e| e.to_string())?;
        guard.config_snapshot()
    };
    family::build_invite_code(&cfg)
}

#[tauri::command]
async fn save_family_announcement(
    state: State<'_, AppState>,
    text: String,
) -> Result<serde_json::Value, String> {
    let family = Arc::clone(&state.family);
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = {
            let guard = family.lock().map_err(|e| e.to_string())?;
            guard.config_snapshot()
        };
        family::update_announcement(&cfg, &text)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn save_family_quota_basis(
    state: State<'_, AppState>,
    plan_label: String,
    gemini_5h_usd: f64,
    gemini_weekly_usd: f64,
    third_party_5h_usd: f64,
    third_party_weekly_usd: f64,
) -> Result<serde_json::Value, String> {
    let family = Arc::clone(&state.family);
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = {
            let guard = family.lock().map_err(|e| e.to_string())?;
            guard.config_snapshot()
        };
        family::update_quota_basis(
            &cfg,
            &plan_label,
            gemini_5h_usd,
            gemini_weekly_usd,
            third_party_5h_usd,
            third_party_weekly_usd,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn open_external_url(url: String) -> Result<(), String> {
    let trimmed = url.trim().to_string();
    if !trimmed.starts_with("https://") && !trimmed.starts_with("http://") {
        return Err("仅支持打开 http:// 或 https:// 网页地址".to_string());
    }
    tauri::async_runtime::spawn_blocking(move || {
        // 不经 cmd 解析，避免 URL 中的 & | ^ 被当成命令分隔符执行
        Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", &trimmed])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("打开默认浏览器失败：{e}"))?;
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn reveal_lite_client(state: State<'_, AppState>) -> Result<String, String> {
    let data_dir = state.data_dir.clone();
    let family = Arc::clone(&state.family);
    tauri::async_runtime::spawn_blocking(move || {
        let mut path_str = {
            let guard = family.lock().map_err(|e| e.to_string())?;
            guard.lite_client_path()
        };
        if path_str.is_empty() || !std::path::Path::new(&path_str).exists() {
            path_str = family::detect_lite_client_path(&data_dir);
        }
        if path_str.is_empty() || !std::path::Path::new(&path_str).exists() {
            return Err("未找到轻量家庭版 YukeAgyPulse.exe，请确认 yuke-agy-pulse 目录存在".to_string());
        }
        Command::new("explorer")
            .arg(format!("/select,{path_str}"))
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("定位文件失败：{e}"))?;
        Ok(path_str)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn quit_app(app: tauri::AppHandle, state: State<AppState>) {
    let handle = app.clone();
    let data_dir = state.data_dir.clone();
    let _ = app.run_on_main_thread(move || {
        request_graceful_exit(&handle, &data_dir);
    });
}

fn csv_esc(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn snapshot_ui_fingerprint(s: &LiveSnapshot) -> String {
    let active_summary: String = s
        .bots
        .iter()
        .filter(|b| b.is_running)
        .take(4)
        .map(|b| {
            format!(
                "{}:{}:{:.1}:{}:{}:{}",
                b.id,
                b.state_label,
                b.current_tps,
                b.stalled,
                b.elapsed_sec / 5,
                b.action_count
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{}|{}|{}|{:.1}|{}|{}|{:.4}|{}|{:.4}|{}",
        s.active_count,
        s.stalled_count,
        s.online_bots,
        s.aggregate_tps,
        s.top_active_name,
        s.today_all.total_tokens,
        s.today_all.total_cost_usd,
        s.today_tarobird.total_tokens,
        s.today_tarobird.total_cost_usd,
        active_summary
    )
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let data_dir = resolve_data_dir();
    let launch_mode = parse_launch_mode();
    let Some(wake_listener) = handle_cli_flags(&data_dir, &launch_mode) else {
        return;
    };
    write_pid(&data_dir);

    let bundle = Arc::new(Mutex::new(EngineBundle {
        telemetry: TelemetryEngine::new(),
        pricing: PricingEngine::new(data_dir.join("custom-prices.json")),
    }));
    let family = Arc::new(Mutex::new(FamilyService::new(&data_dir)));
    let shared_cli_quota: Arc<RwLock<Option<AntigravityQuotaStatus>>> = Arc::new(RwLock::new(None));
    let shared_wb_overlay: Arc<RwLock<Option<dsh::WorkBuddyCliOverlay>>> =
        Arc::new(RwLock::new(None));

    let state = AppState {
        bundle: Arc::clone(&bundle),
        family: Arc::clone(&family),
        shared_cli_quota: Arc::clone(&shared_cli_quota),
        shared_wb_overlay: Arc::clone(&shared_wb_overlay),
        data_dir: data_dir.clone(),
    };

    let bg_bundle = Arc::clone(&bundle);
    let bg_family = Arc::clone(&family);
    let bg_cli_quota = Arc::clone(&shared_cli_quota);
    let wake_data_dir = data_dir.clone();
    let exit_data_dir = data_dir.clone();
    let run_exit_data_dir = data_dir.clone();
    let initial_mode = launch_mode.clone();

    let app = tauri::Builder::default()
        .manage(state)
        .setup(move |app| {
            // 启动单实例本地唤醒与优雅退出监听线程
            let wake_handle = app.handle().clone();
            std::thread::spawn(move || {
                for mut stream in wake_listener.incoming().flatten() {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
                    let mut line = String::new();
                    {
                        let mut reader = BufReader::new(&stream);
                        let _ = reader.read_line(&mut line);
                    }
                    let cmd = line.trim().to_string();
                    let _ = stream.write_all(b"ok\n");
                    let _ = stream.flush();
                    let h = wake_handle.clone();
                    let dd = wake_data_dir.clone();
                    match cmd.as_str() {
                        "quit" => {
                            let _ = wake_handle.run_on_main_thread(move || {
                                request_graceful_exit(&h, &dd);
                            });
                            // 保持监听套接字直至进程真正退出，让 --quit 调用方精确感知退出完成
                            std::thread::sleep(Duration::from_secs(5));
                            break;
                        }
                        "show_dashboard_live" => {
                            std::thread::spawn(move || {
                                reveal_dashboard(&h, Some("live"));
                            });
                        }
                        "show_dashboard" => {
                            std::thread::spawn(move || {
                                reveal_dashboard(&h, None);
                            });
                        }
                        s if s.starts_with("show_dashboard:") => {
                            let view = s.trim_start_matches("show_dashboard:").to_string();
                            std::thread::spawn(move || {
                                reveal_dashboard(&h, Some(view.as_str()));
                            });
                        }
                        "show_widget" => {
                            std::thread::spawn(move || {
                                reveal_widget(&h);
                            });
                        }
                        _ => {}
                    }
                }
            });

            // 仅在非 --daemon 模式下按需创建初始窗口；--daemon 零窗口零 WebView2 启动
            match &initial_mode {
                LaunchMode::Daemon => {}
                LaunchMode::Widget => reveal_widget(app.handle()),
                LaunchMode::Dashboard(view) => reveal_dashboard(app.handle(), view.as_deref()),
                LaunchMode::Quit => {}
            }

            // 系统托盘
            let m_dash = MenuItem::with_id(app, "show_dashboard", "打开用量大盘", true, None::<&str>)?;
            let m_live = MenuItem::with_id(app, "show_dashboard_live", "打开实时脉搏", true, None::<&str>)?;
            let m_family = MenuItem::with_id(app, "show_dashboard_family", "打开家庭组看板", true, None::<&str>)?;
            let m_widget = MenuItem::with_id(app, "show_widget", "显示悬浮微仪", true, None::<&str>)?;
            let m_hide = MenuItem::with_id(app, "hide_widget", "关闭悬浮微仪", true, None::<&str>)?;
            let sep = PredefinedMenuItem::separator(app)?;
            let m_quit = MenuItem::with_id(app, "quit", "退出算力脉搏", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&m_dash, &m_live, &m_family, &m_widget, &m_hide, &sep, &m_quit])?;

            let tray_handle = app.handle().clone();
            let tray_data_dir = exit_data_dir.clone();
            let mut tray_builder = TrayIconBuilder::new()
                .tooltip("与可 · 算力脉搏")
                .menu(&menu)
                .show_menu_on_left_click(false);
            if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }
            let tray = tray_builder
                .on_menu_event(move |app, ev| match ev.id().as_ref() {
                    "show_widget" => {
                        let h = app.clone();
                        std::thread::spawn(move || reveal_widget(&h));
                    }
                    "hide_widget" => close_widget(app),
                    "show_dashboard" => {
                        let h = app.clone();
                        std::thread::spawn(move || reveal_dashboard(&h, None));
                    }
                    "show_dashboard_live" => {
                        let h = app.clone();
                        std::thread::spawn(move || reveal_dashboard(&h, Some("live")));
                    }
                    "show_dashboard_family" => {
                        let h = app.clone();
                        std::thread::spawn(move || reveal_dashboard(&h, Some("family")));
                    }
                    "quit" => request_graceful_exit(app, &tray_data_dir),
                    _ => {}
                })
                .on_tray_icon_event(move |_tray, ev| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = ev
                    {
                        if let Some(w) = tray_handle.get_webview_window("widget") {
                            let minimized = w.is_minimized().unwrap_or(false);
                            if minimized {
                                let h = tray_handle.clone();
                                std::thread::spawn(move || reveal_widget(&h));
                            } else {
                                close_widget(&tray_handle);
                            }
                        } else {
                            let h = tray_handle.clone();
                            std::thread::spawn(move || reveal_widget(&h));
                        }
                    }
                })
                .build(app)?;
            app.manage(tray);

            // 自适应低功耗采集线程：无窗口时仅走轻路径并自动回收重型历史缓存（活跃 2s / 待命 4s）
            let emitter_handle = app.handle().clone();
            std::thread::spawn(move || {
                let mut last_widget_fp = String::new();
                let mut last_dash_fp = String::new();
                let mut had_windows = false;
                let mut initial_trimmed = false;
                loop {
                    let has_any_window = !emitter_handle.webview_windows().is_empty();
                    if had_windows && !has_any_window {
                        // 最后一扇窗关闭：释放 4 万条历史明细缓存并修剪进程 WorkingSet
                        if let Ok(mut guard) = bg_bundle.lock() {
                            guard.telemetry.evict_heavy_caches();
                        }
                        trim_process_working_set();
                    }
                    had_windows = has_any_window;

                    let widget_vis = emitter_handle
                        .get_webview_window("widget")
                        .and_then(|w| w.is_visible().ok())
                        .unwrap_or(false);
                    let dash_vis = emitter_handle
                        .get_webview_window("dashboard")
                        .and_then(|w| w.is_visible().ok())
                        .unwrap_or(false);

                    let snap = {
                        if let Ok(mut guard) = bg_bundle.lock() {
                            let EngineBundle { telemetry, pricing } = &mut *guard;
                            Some(telemetry.build_live_snapshot_with_mode(pricing, !has_any_window))
                        } else {
                            None
                        }
                    };

                    if !has_any_window && !initial_trimmed {
                        trim_process_working_set();
                        initial_trimmed = true;
                    }

                    let next_sleep = if let Some(s) = snap {
                        let fp = snapshot_ui_fingerprint(&s);
                        if widget_vis && fp != last_widget_fp {
                            let _ = emitter_handle.emit_to("widget", "pulse-live", &s);
                            last_widget_fp = fp.clone();
                        } else if !widget_vis {
                            last_widget_fp.clear();
                        }
                        if dash_vis && fp != last_dash_fp {
                            let _ = emitter_handle.emit_to("dashboard", "pulse-live", &s);
                            last_dash_fp = fp;
                        } else if !dash_vis {
                            last_dash_fp.clear();
                        }

                        let is_active = s.active_count > 0 || s.aggregate_tps >= 0.5;
                        if has_any_window {
                            if is_active {
                                Duration::from_secs(2)
                            } else {
                                Duration::from_secs(4)
                            }
                        } else if is_active {
                            Duration::from_secs(3)
                        } else {
                            Duration::from_secs(6)
                        }
                    } else if has_any_window {
                        Duration::from_secs(4)
                    } else {
                        Duration::from_secs(6)
                    };

                    std::thread::sleep(next_sleep);
                }
            });

            // 独立家庭组同步守护线程：接管本机 Antigravity 用量与官方 CLI 实时额度静默上云
            let fam_emitter = app.handle().clone();
            let _ = std::thread::Builder::new()
                .name("family-cloud-sync".to_string())
                .spawn(move || {
                    std::thread::sleep(Duration::from_secs(2));
                    let mut tick: u64 = 0;
                    loop {
                        let force_quota = tick == 0 || tick % 2 == 0;
                        let force_sync = tick == 0;
                        if let Ok(status) = run_family_sync_cycle(
                            &bg_family,
                            &bg_cli_quota,
                            force_quota,
                            force_sync,
                        ) {
                            let _ = fam_emitter.emit_to("dashboard", "pulse-family-sync", &status);
                        }
                        tick = tick.wrapping_add(1);
                        std::thread::sleep(Duration::from_secs(60));
                    }
                });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_live_snapshot,
            get_usage_summary,
            refresh_workbuddy_quota,
            get_request_ledger,
            get_pricing_catalog,
            save_custom_price,
            reset_custom_price,
            refresh_all,
            set_widget_collapsed,
            set_widget_always_on_top,
            hide_widget,
            show_widget,
            open_dashboard,
            sync_theme,
            export_report,
            get_family_config,
            save_family_config,
            get_family_overview,
            sync_family_now,
            rename_family_member,
            delete_family_member,
            clear_family_alert,
            save_family_quota_basis,
            save_family_announcement,
            get_family_invite_code,
            open_external_url,
            reveal_lite_client,
            quit_app,
        ])
        .build(tauri::generate_context!())
        .expect("构建算力脉搏桌面端失败");

    app.run(move |_app_handle, event| match event {
        RunEvent::ExitRequested { api, .. } => {
            if !ALLOW_EXIT.load(Ordering::SeqCst) {
                api.prevent_exit();
            }
        }
        RunEvent::Exit => {
            remove_pid(&run_exit_data_dir);
        }
        _ => {}
    });
}
