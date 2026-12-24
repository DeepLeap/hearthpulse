#![allow(dead_code)]

mod cloud;
mod collector;
mod crypto;
mod grok;
mod pricing;
mod update;

use cloud::{CloudManager, QuotaBasis, SyncStatus};
use collector::{Collector, LocalTelemetrySnapshot};
use serde::Serialize;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, LogicalPosition, LogicalSize, Manager, Size, State, WindowEvent};

const SINGLE_INSTANCE_ADDR: &str = "127.0.0.1:47639";

#[derive(Debug, Clone, Serialize)]
pub struct DashboardPayload {
    pub telemetry: LocalTelemetrySnapshot,
    pub sync: SyncStatus,
    pub quota_basis: QuotaBasis,
    pub family: Option<serde_json::Value>,
    pub update: Option<update::ClientUpdate>,
    pub client_version: String,
}

fn build_payload(
    cloud: &CloudManager,
    telemetry: LocalTelemetrySnapshot,
    sync: SyncStatus,
) -> DashboardPayload {
    DashboardPayload {
        telemetry,
        sync,
        quota_basis: cloud.quota_basis(),
        family: cloud.last_family.clone(),
        update: cloud.pending_update(),
        client_version: update::CLIENT_VERSION.to_string(),
    }
}

struct SharedEngine {
    collector: Collector,
    cloud: CloudManager,
    last_telemetry: Option<LocalTelemetrySnapshot>,
    last_synced_sig: String,
    last_sync_attempt_ms: i64,
}

struct AppState {
    engine: Arc<Mutex<SharedEngine>>,
}

fn acquire_single_instance(after_update: bool) -> Option<TcpListener> {
    // 自更新后的新进程：等旧进程退出释放端口（最多约 8 秒）
    if after_update {
        for _ in 0..40 {
            if let Ok(listener) = TcpListener::bind(SINGLE_INSTANCE_ADDR) {
                return Some(listener);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    match TcpListener::bind(SINGLE_INSTANCE_ADDR) {
        Ok(listener) => Some(listener),
        Err(_) => {
            if let Ok(mut stream) = TcpStream::connect_timeout(
                &SINGLE_INSTANCE_ADDR.parse().unwrap(),
                Duration::from_millis(500),
            ) {
                let _ = stream.write_all(b"show\n");
                let _ = stream.flush();
            }
            None
        }
    }
}

fn reveal_main(app: &tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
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
                let x = (screen_w - 364.0 - 28.0).max(20.0);
                let _ = win.set_position(LogicalPosition { x, y: 74.0 });
            }
        }
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
        if let Ok(hwnd) = win.hwnd() {
            unsafe {
                use windows_sys::Win32::UI::WindowsAndMessaging::{
                    BringWindowToTop, SetForegroundWindow, ShowWindow, SW_SHOW,
                };
                ShowWindow(hwnd.0, SW_SHOW);
                BringWindowToTop(hwnd.0);
                SetForegroundWindow(hwnd.0);
            }
        }
    }
}

fn payload_fingerprint(snap: &LocalTelemetrySnapshot) -> String {
    let q_str: String = snap
        .quota
        .groups
        .iter()
        .flat_map(|g| g.buckets.iter())
        .map(|b| format!("{}:{:.2}:{}", b.id, b.remaining_fraction, b.disabled))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{}|{}|{}|{}|{}|{}|{}",
        snap.today.date,
        snap.today.total_tokens,
        snap.today.requests,
        snap.h5.total_tokens,
        snap.h24.total_tokens,
        snap.d7.total_tokens,
        q_str
    )
}

fn collect_and_maybe_sync(
    engine: &Arc<Mutex<SharedEngine>>,
    force_quota: bool,
    force_sync: bool,
) -> Option<DashboardPayload> {
    let (snap, should_sync) = {
        let mut guard = engine.lock().ok()?;
        let snap = guard.collector.collect(force_quota, false);
        let sig = payload_fingerprint(&snap);
        let now = collector::now_ms();
        let elapsed = now.saturating_sub(guard.last_sync_attempt_ms);
        let need_sync = force_sync
            || guard.last_sync_attempt_ms == 0
            || (sig != guard.last_synced_sig && elapsed >= 15_000)
            || elapsed >= 5 * 60_000;
        guard.last_telemetry = Some(snap.clone());
        (snap, need_sync)
    };

    let payload = {
        let mut guard = engine.lock().ok()?;
        let sync_status = if should_sync {
            guard.last_sync_attempt_ms = collector::now_ms();
            let st = guard.cloud.sync_now(&snap);
            if st.state == "ok" {
                guard.last_synced_sig = payload_fingerprint(&snap);
            }
            st
        } else {
            guard.cloud.last_status.clone()
        };
        build_payload(&guard.cloud, snap, sync_status)
    };

    Some(payload)
}

// 以下三个命令会等待引擎锁（后台线程同步云端时可能持锁数秒），改为 async 在后台线程执行，避免卡住窗口主线程
#[tauri::command]
async fn get_state(state: State<'_, AppState>) -> Result<DashboardPayload, String> {
    let mut guard = state.engine.lock().map_err(|e| e.to_string())?;
    if let Some(t) = guard.last_telemetry.clone() {
        let sync = guard.cloud.last_status.clone();
        return Ok(build_payload(&guard.cloud, t, sync));
    }
    // 首次开窗跳过慢速 CLI 进程，先毫秒级返回本地 Token 数据，随后由后台线程补齐配额并同步上云
    let fast_snap = guard.collector.collect(false, true);
    guard.last_telemetry = Some(fast_snap.clone());
    let sync = guard.cloud.last_status.clone();
    Ok(build_payload(&guard.cloud, fast_snap, sync))
}

#[tauri::command]
async fn refresh_and_sync(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<DashboardPayload, String> {
    let payload = collect_and_maybe_sync(&state.engine, true, true)
        .ok_or_else(|| "刷新与同步失败".to_string())?;
    let _ = app.emit("agy-pulse-update", &payload);
    Ok(payload)
}

#[tauri::command]
async fn save_member_name(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    name: String,
) -> Result<DashboardPayload, String> {
    {
        let mut guard = state.engine.lock().map_err(|e| e.to_string())?;
        guard.cloud.save_member_name(name)?;
    }
    let payload = collect_and_maybe_sync(&state.engine, false, true)
        .ok_or_else(|| "保存昵称后同步失败".to_string())?;
    let _ = app.emit("agy-pulse-update", &payload);
    Ok(payload)
}

#[tauri::command]
async fn join_family(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    code: String,
) -> Result<DashboardPayload, String> {
    {
        let mut guard = state.engine.lock().map_err(|e| e.to_string())?;
        guard.cloud.join_with_invite(&code)?;
    }
    let payload = collect_and_maybe_sync(&state.engine, false, true)
        .ok_or_else(|| "接入后同步失败".to_string())?;
    let _ = app.emit("agy-pulse-update", &payload);
    Ok(payload)
}

#[tauri::command]
async fn apply_update(app: tauri::AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let (pending, cloud_url) = {
        let guard = state.engine.lock().map_err(|e| e.to_string())?;
        (guard.cloud.pending_update(), guard.cloud.cloud_url())
    };
    let u = pending.ok_or_else(|| "当前已是最新版本".to_string())?;
    update::download_and_install(&u, &cloud_url)?;
    // 新版已拉起，稍等前端收到回执后退出旧进程并释放单实例端口
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        app.exit(0);
    });
    Ok(())
}

#[tauri::command]
fn set_collapsed(app: tauri::AppHandle, collapsed: bool) -> Result<(), String> {
    if let Some(win) = app.get_webview_window("main") {
        let h = if collapsed { 108.0 } else { 564.0 };
        win.set_size(Size::Logical(LogicalSize {
            width: 364.0,
            height: h,
        }))
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn set_always_on_top(app: tauri::AppHandle, on_top: bool) -> Result<(), String> {
    if let Some(win) = app.get_webview_window("main") {
        win.set_always_on_top(on_top).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn hide_window(app: tauri::AppHandle) -> Result<(), String> {
    if let Some(win) = app.get_webview_window("main") {
        win.hide().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn quit_app(app: tauri::AppHandle) {
    app.exit(0);
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let after_update = std::env::args().any(|a| a == "--after-update");
    let Some(wake_listener) = acquire_single_instance(after_update) else {
        return;
    };
    update::cleanup_old_binary();

    let engine = Arc::new(Mutex::new(SharedEngine {
        collector: Collector::new(),
        cloud: CloudManager::new(),
        last_telemetry: None,
        last_synced_sig: String::new(),
        last_sync_attempt_ms: 0,
    }));

    let state = AppState {
        engine: Arc::clone(&engine),
    };
    let bg_engine = Arc::clone(&engine);
    let tray_engine = Arc::clone(&engine);

    tauri::Builder::default()
        .manage(state)
        .setup(move |app| {
            // 单实例唤醒监听线程
            let wake_handle = app.handle().clone();
            std::thread::spawn(move || {
                for stream in wake_listener.incoming().flatten() {
                    let mut reader = BufReader::new(stream);
                    let mut line = String::new();
                    let _ = reader.read_line(&mut line);
                    let h = wake_handle.clone();
                    let _ = wake_handle.run_on_main_thread(move || {
                        reveal_main(&h);
                    });
                }
            });

            // 初始定位于屏幕右上舒适区
            if let Some(win) = app.get_webview_window("main") {
                if let Ok(Some(mon)) = win.primary_monitor() {
                    let scale = mon.scale_factor();
                    let screen_w = mon.size().width as f64 / scale;
                    let x = (screen_w - 364.0 - 28.0).max(20.0);
                    let _ = win.set_position(LogicalPosition { x, y: 74.0 });
                }
            }

            // 系统托盘
            let m_show = MenuItem::with_id(app, "show", "显示算力脉搏", true, None::<&str>)?;
            let m_sync = MenuItem::with_id(app, "sync", "立即刷新并同步", true, None::<&str>)?;
            let sep = PredefinedMenuItem::separator(app)?;
            let m_quit = MenuItem::with_id(app, "quit", "退出程序", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&m_show, &m_sync, &sep, &m_quit])?;

            let tray_handle = app.handle().clone();
            let mut tray_builder = TrayIconBuilder::new()
                .tooltip("Antigravity 算力脉搏")
                .menu(&menu)
                .show_menu_on_left_click(false);
            if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }
            let tray = tray_builder
                .on_menu_event(move |app, ev| match ev.id().as_ref() {
                    "show" => reveal_main(app),
                    "sync" => {
                        let eng = Arc::clone(&tray_engine);
                        let h = app.clone();
                        std::thread::spawn(move || {
                            if let Some(payload) = collect_and_maybe_sync(&eng, true, true) {
                                let _ = h.emit("agy-pulse-update", &payload);
                            }
                        });
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(move |_tray, ev| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = ev
                    {
                        if let Some(w) = tray_handle.get_webview_window("main") {
                            let visible = w.is_visible().unwrap_or(false);
                            let focused = w.is_focused().unwrap_or(false);
                            if visible && focused {
                                let _ = w.hide();
                            } else {
                                reveal_main(&tray_handle);
                            }
                        }
                    }
                })
                .build(app)?;
            app.manage(tray);

            // 打开瞬间先秒级推送本地 Token，紧接着拉取官方 CLI 配额并立刻同步上云
            let emitter = app.handle().clone();
            std::thread::spawn(move || {
                // 第一拍：极速本地日志渲染（约 1 秒内出数）
                if let Ok(mut guard) = bg_engine.lock() {
                    let fast_snap = guard.collector.collect(false, true);
                    guard.last_telemetry = Some(fast_snap.clone());
                    let sync = guard.cloud.last_status.clone();
                    let fast_payload = build_payload(&guard.cloud, fast_snap, sync);
                    let _ = emitter.emit("agy-pulse-update", &fast_payload);
                }

                // 第二拍：拉取官方 agy usage 配额并立即同步至家庭组云端
                if let Some(payload) = collect_and_maybe_sync(&bg_engine, true, true) {
                    let _ = emitter.emit("agy-pulse-update", &payload);
                    // 测试/无人值守场景：设置 HEARTHPULSE_AUTO_UPDATE=1 时发现新版自动更新
                    if std::env::var("HEARTHPULSE_AUTO_UPDATE").ok().as_deref() == Some("1") {
                        if let Some(u) = payload.update.clone() {
                            let cloud_url = bg_engine
                                .lock()
                                .map(|g| g.cloud.cloud_url())
                                .unwrap_or_default();
                            if update::download_and_install(&u, &cloud_url).is_ok() {
                                emitter.exit(0);
                                return;
                            }
                        }
                    }
                }

                // 后续每 45 秒静默更新本地界面，有新数据变化或满 5 分钟自动同步云端
                let mut tick: u64 = 0;
                loop {
                    std::thread::sleep(Duration::from_secs(45));
                    tick += 1;
                    let force_quota = tick % 3 == 0; // 每约 2 分钟刷新一次 CLI 剩余额度
                    if let Some(payload) = collect_and_maybe_sync(&bg_engine, force_quota, false) {
                        let _ = emitter.emit("agy-pulse-update", &payload);
                    }
                }
            });

            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            refresh_and_sync,
            save_member_name,
            join_family,
            apply_update,
            set_collapsed,
            set_always_on_top,
            hide_window,
            quit_app,
        ])
        .run(tauri::generate_context!())
        .expect("启动 Antigravity 算力脉搏失败");
}
