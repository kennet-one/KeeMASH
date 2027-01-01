mod afterburner_shared;
mod ccc_daemon;
mod gpu_residency;
mod graphics_runtime;
mod hwinfo_shared;
mod l2_chat;
mod local_updater;
mod memory_test;
mod models;
mod ota;
mod process_control;
mod resource_monitor;
mod root_service;
mod runtime;
mod serial_service;
mod voice;
mod voice_stream;
mod vram_telemetry;
mod weather;

use ccc_daemon::{
    inspect_shared_daemon, restart_shared_daemon, start_shared_daemon, stop_shared_daemon,
};
use gpu_residency::{GpuResidencyManager, ProcessIdentity, SetProcessPolicyRequest};
use graphics_runtime::{GraphicsRuntimeManager, GraphicsRuntimeStatus};
use local_updater::{
    installer_sha256, launch_update_helper, local_update_root, resolve_local_update,
    sync_remote_update,
};
use memory_test::{launch_windows_memory_diagnostic, MemoryTestController, MemoryTestRequest};
use models::{ResourceSample, SerialPortInfo, SerialStatus, WeatherSnapshot};
use process_control::{close_process, terminate_process, terminate_process_tree};
use resource_monitor::ResourceMonitor;
use root_service::{MeshCommandResult, RootService, RootStatus};
use runtime::{
    RuntimeAction, RuntimeController, RuntimeDispatchRequest, RuntimeHistoryPage, RuntimeSnapshot,
};
use serial_service::SerialService;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::{env, fs, thread, time::Duration};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, RunEvent, State};

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
use windows_sys::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDOK, MB_DEFBUTTON2, MB_ICONWARNING, MB_OKCANCEL, MB_SETFOREGROUND,
};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// L2 background mode: true while the main window is hidden to tray (or
/// booting hidden). External shows (Win32 ShowWindow from the admin bridge)
/// never pass through show_main_window, so the Focused handler uses this
/// flag to sync the frontend visibility state on focus.
static L2_HIDDEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Kiosk PC-agent: the KeeMASH daemon owns the kiosk data feed. The agent
/// (LibreHardwareMonitor-backed, /api/kiosk on 8088) is spawned hidden as a
/// child if nothing is already serving the port - idempotent against the
/// logon scheduled task and orphaned instances from a previous run.
#[cfg(windows)]
const KIOSK_AGENT_EXE: &str = "C:/mtk-job/pc-agent/MashAgent.exe";
#[cfg(windows)]
const KIOSK_AGENT_PORT: u16 = 8088;

#[cfg(windows)]
fn spawn_kiosk_agent_if_needed() {
    std::thread::spawn(|| {
        let already_serving = std::net::TcpStream::connect(("127.0.0.1", KIOSK_AGENT_PORT)).is_ok();
        if already_serving {
            return;
        }
        // A sibling spawn may be mid-bind (logon task race): give it a
        // moment before starting a duplicate that would lose the bind.
        std::thread::sleep(std::time::Duration::from_secs(2));
        if std::net::TcpStream::connect(("127.0.0.1", KIOSK_AGENT_PORT)).is_ok() {
            return;
        }
        let exe = std::path::Path::new(KIOSK_AGENT_EXE);
        if !exe.exists() {
            eprintln!("kiosk agent not found: {}", KIOSK_AGENT_EXE);
            return;
        }
        match std::process::Command::new(exe)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
        {
            Ok(child) => {
                let _ = child.id();
            }
            Err(error) => {
                eprintln!("kiosk agent spawn failed: {error}");
            }
        }
    });
}

/// L2 background mode: show+focus the main window and tell the renderer it is
/// visible. `user` marks explicit intent (tray "Показати", frontend l2-show);
/// implicit triggers (single-instance second launch from any helper/updater
/// spawn) must NOT steal the screen during a --start-hidden boot.
fn show_main_window(app: &AppHandle, user: bool) {
    if user {
        START_HIDDEN_LATCH.store(false, std::sync::atomic::Ordering::Release);
    } else if START_HIDDEN_LATCH.load(std::sync::atomic::Ordering::Acquire)
        && HIDDEN_BOOT_GUARDED.load(std::sync::atomic::Ordering::Acquire)
    {
        return;
    }
    L2_HIDDEN.store(false, std::sync::atomic::Ordering::Release);
    l2_apply_background(app, false);
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
        let _ = app.emit("l2-visibility", true);
    }
}

/// L2 background mode: relax the Rust-side samplers while the window is
/// hidden. The mesh link, its maintenance loop and the tray tooltip keep
/// running untouched - only the PC-hardware sampling (resources 1s -> 10s,
/// GPU residency 3s -> paused) slows down; widgets refresh on show.
fn l2_apply_background(app: &AppHandle, background: bool) {
    let state = app.state::<AppState>();
    // TelemetryStream phase 2.5: the sampler interval is adaptive (see
    // ResourceMonitor::recompute_interval) - hidden relaxes to the 10 s
    // keepalive, visible restores profile/interest-aware cadence. The old
    // hardcoded 1 s on show used to stomp the profile telemetryIntervalMs.
    state.resources.set_background(background);
    if background {
        state.gpu_residency.stop();
    } else {
        let _ = state.gpu_residency.start(Arc::clone(&state.resources));
    }
}

/// L2 background mode: build the tray (menu + live mesh status tooltip) and
/// keep the tooltip fresh from the already-running root service loop.
/// Returns None when no tray icon is available; the caller then keeps the
/// default close-to-exit behavior.
fn install_l2_tray(app: &AppHandle, root: &RootService) -> Option<TrayIcon> {
    let show = MenuItem::with_id(app, "l2-show", "Показати KeeMASH", true, None::<&str>).ok()?;
    let quit = MenuItem::with_id(app, "l2-quit", "Вийти", true, None::<&str>).ok()?;
    let menu = Menu::with_items(app, &[&show, &quit]).ok()?;
    let icon = app.default_window_icon().cloned()?;
    let tray = TrayIconBuilder::with_id("l2-tray")
        .icon(icon)
        .tooltip("KeeMASH L2")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app_handle, event| match event.id.as_ref() {
            "l2-show" => show_main_window(app_handle, true),
            "l2-quit" => app_handle.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if matches!(event, TrayIconEvent::DoubleClick { .. }) {
                show_main_window(tray.app_handle(), true);
            }
        })
        .build(app)
        .ok()?;
    // Live tooltip from the root service status: the tray is the at-a-glance
    // L2 presence indicator even while the window is hidden.
    let root_for_tray = root.clone();
    let tray_for_tooltip = tray.clone();
    thread::spawn(move || loop {
        let status = root_for_tray.status();
        let tooltip = if status.connected {
            match status.latency_ms {
                Some(latency) => format!("KeeMASH L2 — онлайн · {latency} ms"),
                None => "KeeMASH L2 — онлайн".to_string(),
            }
        } else {
            "KeeMASH L2 — офлайн".to_string()
        };
        let _ = tray_for_tooltip.set_tooltip(Some(&tooltip));
        thread::sleep(Duration::from_secs(5));
    });
    Some(tray)
}

struct AppState {
    serial: SerialService,
    root: RootService,
    /// L2 background mode: true once the tray is installed, so window close
    /// hides instead of exiting (the process keeps the mesh link alive).
    l2_tray: Arc<std::sync::atomic::AtomicBool>,
    weather: Arc<Mutex<Option<WeatherSnapshot>>>,
    resources: Arc<ResourceMonitor>,
    gpu_residency: Arc<GpuResidencyManager>,
    graphics: Arc<GraphicsRuntimeManager>,
    memory_test: Arc<MemoryTestController>,
    runtime: Arc<RuntimeController>,
}

/// Process-lifetime latch for --start-hidden boots: the frontend's
/// `frontend_ready` handshake must NOT re-show the window the shell already
/// hid (the agent starts the app hidden precisely so it never covers the
/// user's screen; the tray "Показати" restores it).
static START_HIDDEN_LATCH: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
/// True only during the first ~10 s of a --start-hidden boot, while helper /
/// updater children are expected to bounce the single-instance plugin.
static HIDDEN_BOOT_GUARDED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Pull model for the L2 visibility: the frontend's optimistic cache starts
/// "visible"; events emitted before the webview mounts (hidden boots) are
/// lost, so the frontend also QUERIES the real state at mount.
#[tauri::command]
fn l2_query_visibility(app: AppHandle) -> Result<bool, String> {
    Ok(app
        .get_webview_window("main")
        .map(|window| window.is_visible().unwrap_or(true))
        .unwrap_or(true))
}

#[tauri::command]
fn frontend_ready(app: AppHandle) -> Result<(), String> {
    let window = app
        .get_webview_window("main")
        .ok_or("Main window was not created")?;
    // The frontend's visibility cache starts optimistic (true). A --start-hidden
    // boot emits l2-visibility=false from setup BEFORE the webview loads, so
    // nobody hears it and the hidden app would keep running the full
    // foreground workload (timers, pops, console churn) while in tray.
    // Re-emit the real state at the handshake; the listener is wired by now.
    let visible = window.is_visible().unwrap_or(true);
    let _ = app.emit("l2-visibility", visible);
    if START_HIDDEN_LATCH.load(std::sync::atomic::Ordering::Acquire) {
        return Ok(());
    }
    window.show().map_err(|error| error.to_string())?;
    window.set_focus().map_err(|error| error.to_string())
}

fn serial_list(state: &AppState) -> Result<Vec<SerialPortInfo>, String> {
    state.serial.list()
}

fn serial_open(app: &AppHandle, state: &AppState, path: String) -> Result<SerialStatus, String> {
    let status = state.serial.open(app, path, Arc::clone(&state.runtime))?;
    let _ = publish_mixer_weather(&state.serial, &state.weather);
    Ok(status)
}

fn serial_close(app: &AppHandle, state: &AppState) -> Result<SerialStatus, String> {
    let _ = state.serial.send("mixer.weather:off".into());
    state.serial.close(app)
}

fn serial_status(state: &AppState) -> SerialStatus {
    state.serial.status()
}

fn serial_send(state: &AppState, message: String) -> Result<(), String> {
    state.serial.send(message)
}

#[tauri::command]
fn mesh_status(state: State<'_, AppState>) -> RootStatus {
    state.root.status()
}

#[tauri::command]
async fn mesh_open_task_monitor(
    state: State<'_, AppState>,
    target_mac: String,
) -> Result<(), String> {
    let root = state.root.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let url = root.task_monitor_url(target_mac)?;
        #[cfg(windows)]
        {
            let wide: Vec<u16> = url.encode_utf16().chain(Some(0)).collect();
            let result = unsafe {
                windows_sys::Win32::UI::Shell::ShellExecuteW(
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    wide.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    1,
                )
            };
            if result as isize <= 32 {
                return Err("Windows could not open the default browser".into());
            }
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = url;
            Err("Task Monitor browser launch requires Windows".into())
        }
    })
    .await
    .map_err(|error| format!("Task Monitor launcher failed: {error}"))?
}

#[tauri::command]
async fn mesh_pair(state: State<'_, AppState>) -> Result<RootStatus, String> {
    let root = state.root.clone();
    let serial = state.serial.clone();
    tauri::async_runtime::spawn_blocking(move || root.pair_native(&serial))
        .await
        .map_err(|error| format!("KeeLink commissioning worker failed: {error}"))?
}

#[tauri::command]
async fn mesh_revoke(state: State<'_, AppState>) -> Result<(), String> {
    static CONFIRMING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    use std::sync::atomic::Ordering;
    if CONFIRMING.swap(true, Ordering::AcqRel) {
        return Err("Pairing confirmation already open".into());
    }
    let root = state.root.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let identity = root.status().root_identity.ok_or("No paired root identity")?;
        require_native_confirmation("Forget KeeLink pairing", &format!(
            "Root: {identity}\n\nRemove trusted access and disconnect? Reconnecting may require physical commissioning.\n\nCancel preserves the connection."
        ))?;
        root.revoke(&identity)
    }).await.map_err(|error| format!("Pairing confirmation failed: {error}"));
    CONFIRMING.store(false, Ordering::Release);
    result?
}

#[tauri::command]
async fn mesh_send(
    state: State<'_, AppState>,
    owner: String,
    message: String,
) -> Result<MeshCommandResult, String> {
    let root = state.root.clone();
    tauri::async_runtime::spawn_blocking(move || root.send(owner, message))
        .await
        .map_err(|error| format!("KeeLink command worker failed: {error}"))?
}

async fn resources_sample(state: &AppState) -> Result<ResourceSample, String> {
    let resources = Arc::clone(&state.resources);
    tauri::async_runtime::spawn_blocking(move || resources.sample())
        .await
        .map_err(|error| format!("Resource sampler failed: {error}"))
}

async fn gpu_residency_snapshot(state: &AppState) -> Result<serde_json::Value, String> {
    let aggregate = resources_sample(state).await?;
    let used = aggregate.gpu.memory_used_mi_b.unwrap_or_default().max(0.0) as u64 * 1024 * 1024;
    let total = aggregate.gpu.memory_total_mi_b.unwrap_or_default().max(0.0) as u64 * 1024 * 1024;
    let manager = Arc::clone(&state.gpu_residency);
    let snapshot = tauri::async_runtime::spawn_blocking(move || manager.snapshot(used, total))
        .await
        .map_err(|error| format!("GPU residency worker failed: {error}"))??;
    serde_json::to_value(snapshot).map_err(|error| error.to_string())
}

async fn memory_test_status(state: &AppState) -> Result<memory_test::MemoryTestStatus, String> {
    let controller = Arc::clone(&state.memory_test);
    tauri::async_runtime::spawn_blocking(move || controller.status())
        .await
        .map_err(|error| format!("Memory test status failed: {error}"))
}

fn mixer_weather_command(chance: Option<f64>) -> String {
    match chance.filter(|value| value.is_finite() && *value >= 0.0 && *value <= 100.0) {
        Some(value) => format!("mixer.weather:{:.0}", value.round()),
        None => "mixer.weather:?".into(),
    }
}

fn publish_mixer_weather(
    serial: &SerialService,
    weather: &Arc<Mutex<Option<WeatherSnapshot>>>,
) -> Result<(), String> {
    if !serial.status().connected {
        return Ok(());
    }
    let chance = weather
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .and_then(|snapshot| snapshot.daily.precipitation_probability_max_percent);
    serial.send(mixer_weather_command(chance))
}

async fn weather_refresh(state: &AppState) -> Result<WeatherSnapshot, String> {
    let snapshot = weather::fetch_weather().await?;
    *state
        .weather
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(snapshot.clone());
    let _ = publish_mixer_weather(&state.serial, &state.weather);
    Ok(snapshot)
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct KenUltraCatalogEnvelope {
    catalog: serde_json::Value,
    source_path: String,
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct LocalUpdateStatus {
    current_version: String,
    available: bool,
    version: Option<String>,
    published_at: Option<String>,
    installer_name: Option<String>,
    bytes: Option<u64>,
    source: String,
    message: String,
}

fn local_update_check(app: &AppHandle) -> Result<LocalUpdateStatus, String> {
    let current_version = app.package_info().version.to_string();
    let root = local_update_root()?;
    let remote = sync_remote_update(&root, &current_version);
    let update = resolve_local_update(&root, &current_version)?;
    Ok(match update {
        Some(update) => LocalUpdateStatus {
            current_version,
            available: true,
            version: Some(update.manifest.version),
            published_at: Some(update.manifest.published_at),
            installer_name: update
                .installer_path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned()),
            bytes: Some(update.manifest.bytes),
            source: if remote.as_ref().is_ok_and(|downloaded| *downloaded) {
                "github".into()
            } else {
                "signed-cache".into()
            },
            message: "Signed KeeMASH release is ready".to_string(),
        },
        None => LocalUpdateStatus {
            current_version,
            available: false,
            version: None,
            published_at: None,
            installer_name: None,
            bytes: None,
            source: "github".into(),
            message: match remote {
                Ok(_) => "Installed KeeMASH version is current".to_string(),
                Err(error) => format!("Installed version is current in cache; {error}"),
            },
        },
    })
}

fn local_update_install(app: &AppHandle, state: &AppState) -> Result<(), String> {
    let current_version = app.package_info().version.to_string();
    let root = local_update_root()?;
    let _ = sync_remote_update(&root, &current_version);
    let update = resolve_local_update(&root, &current_version)?
        .ok_or("No newer local KeeMASH build is available")?;
    let actual_sha256 = installer_sha256(&update.installer_path)?;
    if !actual_sha256.eq_ignore_ascii_case(&update.manifest.sha256) {
        return Err("Installer SHA256 does not match the update manifest".to_string());
    }
    require_native_confirmation(
        "Install KeeMASH update",
        &format!(
            "Install signed KeeMASH {} ({:.1} MiB)?\n\nInstaller: {}\nSHA-256: {}\n\nKeeMASH will close and restart after installation.",
            update.manifest.version,
            update.manifest.bytes as f64 / 1024.0 / 1024.0,
            update.manifest.installer,
            update.manifest.sha256
        ),
    )?;
    let serial_path = state.serial.status().path;
    state.gpu_residency.stop();
    state.resources.stop();
    if let Err(error) = state.serial.close(app) {
        let _ = state
            .resources
            .start(app.clone(), Arc::clone(&state.runtime));
        let _ = state.gpu_residency.start(Arc::clone(&state.resources));
        sync_runtime_lifecycle(state);
        return Err(error);
    }
    let installed_exe =
        env::current_exe().map_err(|error| format!("Current executable lookup failed: {error}"))?;
    if let Err(error) = launch_update_helper(&current_version, &installed_exe, &update) {
        let _ = state
            .resources
            .start(app.clone(), Arc::clone(&state.runtime));
        let _ = state.gpu_residency.start(Arc::clone(&state.resources));
        sync_runtime_lifecycle(state);
        if let Some(path) = serial_path {
            let _ = state.serial.open(app, path, Arc::clone(&state.runtime));
        }
        return Err(error);
    }
    thread::spawn(|| {
        thread::sleep(Duration::from_millis(300));
        std::process::exit(0);
    });
    Ok(())
}

fn require_native_confirmation(title: &str, message: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        let title = title.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
        let message = message.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
        let result = unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                message.as_ptr(),
                title.as_ptr(),
                MB_OKCANCEL | MB_ICONWARNING | MB_SETFOREGROUND | MB_DEFBUTTON2,
            )
        };
        if result != IDOK {
            return Err("Operation cancelled by user".into());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (title, message);
        Err("Native confirmation is supported only on Windows".into())
    }
}

fn reboot_to_firmware() -> Result<(), String> {
    #[cfg(windows)]
    {
        let output = Command::new("shutdown.exe")
            .args([
                "/r",
                "/fw",
                "/t",
                "3",
                "/d",
                "p:0:0",
                "/c",
                "KeeMASH requested UEFI firmware settings",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|error| format!("Unable to request firmware restart: {error}"))?;
        if !output.status.success() {
            let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(if detail.is_empty() {
                format!(
                    "Windows rejected firmware restart with status {}",
                    output.status
                )
            } else {
                format!("Windows rejected firmware restart: {detail}")
            });
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Err("Restart to firmware settings is available only on Windows".into())
    }
}

fn schedule_system_power(action: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        let mode = match action {
            "restart" => "/r",
            "shutdown" => "/s",
            _ => return Err(format!("Unsupported system power action: {action}")),
        };
        let message = if action == "restart" {
            "KeeMASH scheduled a Windows restart"
        } else {
            "KeeMASH scheduled a Windows shutdown"
        };
        run_shutdown(&[mode, "/t", "15", "/d", "p:0:0", "/c", message])
    }
    #[cfg(not(windows))]
    {
        let _ = action;
        Err("System power controls are available only on Windows".into())
    }
}

fn cancel_system_power() -> Result<(), String> {
    #[cfg(windows)]
    {
        run_shutdown(&["/a"])
    }
    #[cfg(not(windows))]
    {
        Err("System power controls are available only on Windows".into())
    }
}

#[cfg(windows)]
fn run_shutdown(arguments: &[&str]) -> Result<(), String> {
    let output = Command::new("shutdown.exe")
        .args(arguments)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|error| format!("Unable to invoke Windows power control: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Err(if detail.is_empty() {
        format!(
            "Windows rejected power control with status {}",
            output.status
        )
    } else {
        format!("Windows rejected power control: {detail}")
    })
}

pub fn maybe_run_update_helper() -> Option<i32> {
    local_updater::maybe_run_update_helper()
}

pub fn schedule_update_cleanup() {
    local_updater::schedule_update_cleanup();
}

pub fn maybe_run_graphics_restart_helper() -> Option<i32> {
    graphics_runtime::maybe_run_restart_helper()
}

fn kenultra_catalog_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(explicit) = env::var("KEEMASH_KENULTRA_CATALOG") {
        if !explicit.trim().is_empty() {
            candidates.push(PathBuf::from(explicit));
        }
    }
    if let Ok(home) = env::var("USERPROFILE") {
        let home = PathBuf::from(home);
        candidates.push(home.join("Desktop/grafs/KenULTRABIOS-Brain/.kenultra/mash-bridge.json"));
        candidates.push(
            home.join("Documents/KenULTRABIOS/reports/obsidian-generated/catalog/mash-bridge.json"),
        );
    }
    candidates
}

fn validate_kenultra_catalog(catalog: &serde_json::Value) -> Result<(), String> {
    let safety = catalog
        .get("safety")
        .ok_or("Catalog has no safety declaration")?;
    if safety.get("mode").and_then(serde_json::Value::as_str) != Some("read-only-simulation")
        || safety
            .get("firmwareWrite")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || safety
            .get("rawFirmwareIncluded")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        || safety
            .get("privateInventoryIncluded")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
    {
        return Err("Catalog safety declaration rejected".to_string());
    }
    if !catalog
        .get("nodes")
        .is_some_and(serde_json::Value::is_array)
        || !catalog
            .get("edges")
            .is_some_and(serde_json::Value::is_array)
    {
        return Err("Catalog graph arrays are missing".to_string());
    }
    Ok(())
}

async fn kenultra_catalog_load() -> Result<KenUltraCatalogEnvelope, String> {
    let path = kenultra_catalog_candidates()
        .into_iter()
        .find(|candidate| candidate.is_file())
        .ok_or("KenULTRABIOS mash-bridge.json was not found in the local vault")?;
    let size = fs::metadata(&path)
        .map_err(|error| format!("Catalog metadata failed: {error}"))?
        .len();
    if size > 32 * 1024 * 1024 {
        return Err(format!(
            "Catalog is larger than the 32 MiB safety limit: {size} bytes"
        ));
    }
    let text =
        fs::read_to_string(&path).map_err(|error| format!("Catalog read failed: {error}"))?;
    let catalog: serde_json::Value =
        serde_json::from_str(&text).map_err(|error| format!("Catalog JSON failed: {error}"))?;
    validate_kenultra_catalog(&catalog)?;
    Ok(KenUltraCatalogEnvelope {
        catalog,
        source_path: path.display().to_string(),
    })
}

#[tauri::command]
fn runtime_bootstrap(state: State<'_, AppState>) -> RuntimeSnapshot {
    sync_runtime_lifecycle(&state);
    state.runtime.snapshot()
}

#[tauri::command]
fn runtime_apply_action(
    app: AppHandle,
    state: State<'_, AppState>,
    action: RuntimeAction,
    expected_revision: Option<u64>,
) -> Result<RuntimeSnapshot, String> {
    let snapshot = state
        .runtime
        .apply_action(&app, action, expected_revision)?;
    sync_runtime_lifecycle(&state);
    let _ = app.emit("runtime-snapshot", snapshot.clone());
    Ok(snapshot)
}

#[tauri::command]
fn runtime_history(
    state: State<'_, AppState>,
    kind: Option<String>,
    cursor: Option<u64>,
    limit: Option<usize>,
) -> RuntimeHistoryPage {
    state.runtime.history(
        kind.as_deref(),
        cursor.unwrap_or_default(),
        limit.unwrap_or(100),
    )
}

#[tauri::command]
fn graphics_runtime_status(state: State<'_, AppState>) -> Result<GraphicsRuntimeStatus, String> {
    state
        .graphics
        .status(state.runtime.master_gpu_luid(), &state.gpu_residency)
}

#[tauri::command]
fn admin_graphics_set_master(
    app: AppHandle,
    state: State<'_, AppState>,
    luid: Option<String>,
) -> Result<GraphicsRuntimeStatus, String> {
    if !state
        .runtime
        .capability_granted("monitor", "hardware.lowlevel")
    {
        return Err("Monitor hardware.lowlevel capability is required".into());
    }
    let current = state
        .graphics
        .status(state.runtime.master_gpu_luid(), &state.gpu_residency)?;
    if current.selected.luid.as_deref() == luid.as_deref() {
        return Ok(current);
    }
    let next_name = match luid.as_ref() {
        None => "Auto (Windows)",
        Some(value) => current
            .adapters
            .iter()
            .find(|adapter| adapter.luid.eq_ignore_ascii_case(value))
            .map(|adapter| adapter.name.as_str())
            .ok_or("Selected GPU is not available")?,
    };
    require_native_confirmation(
        "Change KeeMASH master GPU",
        &format!(
            "Change master GPU from {} to {}?\n\nKeeMASH-owned GPU contexts will be recreated after a full restart. Existing VRAM allocations are released; external applications are not changed.",
            current.selected.name, next_name
        ),
    )?;
    let (snapshot, status) =
        state
            .graphics
            .set_master(&app, &state.runtime, &state.gpu_residency, luid)?;
    let _ = app.emit("runtime-snapshot", snapshot);
    let _ = app.emit("graphics-runtime-status", status.clone());
    Ok(status)
}

#[tauri::command]
fn admin_graphics_restart(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    if !state
        .runtime
        .capability_granted("monitor", "hardware.lowlevel")
    {
        return Err("Monitor hardware.lowlevel capability is required".into());
    }
    require_native_confirmation(
        "Restart KeeMASH",
        "Restart KeeMASH now to apply the master GPU selection? Background telemetry and serial connections will reconnect after startup.",
    )?;
    graphics_runtime::launch_restart_helper()?;
    state.gpu_residency.stop();
    state.resources.stop();
    let _ = state.serial.send("mixer.weather:off".into());
    let _ = state.serial.close(&app);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(250));
        app.exit(0);
    });
    Ok(())
}

fn is_admin_operation(operation: &str) -> bool {
    matches!(
        operation,
        "gpu.residency.setProcessPolicy"
            | "gpu.residency.undoProcessPolicy"
            | "gpu.residency.removeRule"
            | "gpu.residency.attachAgent"
            | "gpu.residency.detachAgent"
            | "gpu.residency.applyResourcePolicy"
            | "gpu.residency.forceEvict"
            | "gpu.residency.makeResident"
            | "process.close"
            | "process.terminate"
            | "process.terminateTree"
            | "ccc.start"
            | "ccc.stop"
            | "ccc.restart"
            | "memory.test.start"
            | "memory.test.stop"
            | "memory.diagnostic.open"
            | "updates.install"
            | "ota.upload"
            | "system.rebootToFirmware"
            | "system.restart"
            | "system.shutdown"
            | "system.cancelPower"
    )
}

#[tauri::command]
async fn runtime_dispatch(
    app: AppHandle,
    state: State<'_, AppState>,
    request: RuntimeDispatchRequest,
) -> Result<serde_json::Value, String> {
    if is_admin_operation(&request.operation) {
        return Err(format!(
            "{} is not available through the standard runtime channel",
            request.operation
        ));
    }
    runtime_dispatch_inner(app, state, request).await
}

async fn dispatch_fixed_admin_operation(
    app: AppHandle,
    state: State<'_, AppState>,
    operation: &'static str,
    payload: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let request = RuntimeDispatchRequest {
        operation: operation.into(),
        payload,
    };
    runtime_dispatch_inner(app, state, request).await
}

macro_rules! fixed_admin_command {
    ($name:ident, $operation:literal) => {
        #[tauri::command]
        async fn $name(
            app: AppHandle,
            state: State<'_, AppState>,
            #[allow(unused_variables)] payload: Option<serde_json::Value>,
        ) -> Result<serde_json::Value, String> {
            dispatch_fixed_admin_operation(
                app,
                state,
                $operation,
                payload.unwrap_or_else(|| serde_json::json!({})),
            )
            .await
        }
    };
}

fixed_admin_command!(
    admin_gpu_set_process_policy,
    "gpu.residency.setProcessPolicy"
);
fixed_admin_command!(
    admin_gpu_undo_process_policy,
    "gpu.residency.undoProcessPolicy"
);
fixed_admin_command!(admin_gpu_remove_rule, "gpu.residency.removeRule");
fixed_admin_command!(admin_process_close, "process.close");
fixed_admin_command!(admin_process_terminate, "process.terminate");
fixed_admin_command!(admin_process_terminate_tree, "process.terminateTree");
fixed_admin_command!(admin_ccc_start, "ccc.start");
fixed_admin_command!(admin_ccc_stop, "ccc.stop");
fixed_admin_command!(admin_ccc_restart, "ccc.restart");
fixed_admin_command!(admin_memory_test_start, "memory.test.start");
fixed_admin_command!(admin_memory_test_stop, "memory.test.stop");
fixed_admin_command!(admin_memory_diagnostic_open, "memory.diagnostic.open");
fixed_admin_command!(admin_update_install, "updates.install");
fixed_admin_command!(admin_ota_upload, "ota.upload");
fixed_admin_command!(admin_system_reboot_to_firmware, "system.rebootToFirmware");
fixed_admin_command!(admin_system_restart, "system.restart");
fixed_admin_command!(admin_system_shutdown, "system.shutdown");
fixed_admin_command!(admin_system_cancel_power, "system.cancelPower");

/// Resolves the node0 HTTPS base address from the root service status.
///
/// The OTA client talks straight to node0 over HTTPS, so it works even while
/// the mesh WebSocket link is reconnecting; only the last known address is
/// required.
fn root_address(state: &State<'_, AppState>) -> Result<String, String> {
    state
        .root
        .status()
        .address
        .filter(|address| !address.trim().is_empty())
        .ok_or_else(|| "node0 address is unknown (root service has no link)".into())
}

async fn runtime_dispatch_inner(
    app: AppHandle,
    state: State<'_, AppState>,
    request: RuntimeDispatchRequest,
) -> Result<serde_json::Value, String> {
    state.runtime.authorize(&request)?;
    let result = match request.operation.as_str() {
        "serial.list" => serde_json::to_value(serial_list(&state)?),
        "serial.open" => {
            let path = request
                .payload
                .get("path")
                .and_then(serde_json::Value::as_str)
                .ok_or("serial.open requires payload.path")?;
            serde_json::to_value(serial_open(&app, &state, path.to_string())?)
        }
        "serial.close" => serde_json::to_value(serial_close(&app, &state)?),
        "serial.status" => serde_json::to_value(serial_status(&state)),
        "serial.send" => {
            let message = request
                .payload
                .get("message")
                .and_then(serde_json::Value::as_str)
                .ok_or("serial.send requires payload.message")?;
            serial_send(&state, message.to_string())?;
            state.runtime.record(
                "log",
                serde_json::json!({"direction": "tx", "text": message}),
            );
            Ok(serde_json::Value::Null)
        }
        "mesh.status" => serde_json::to_value(state.root.status()),
        "mesh.pair" => serde_json::to_value(state.root.pair_native(&state.serial)?),
        "mesh.revoke" => {
            return Err("Pairing removal requires the dedicated confirmation command".into());
        }
        "mesh.send" => {
            let owner = request
                .payload
                .get("owner")
                .and_then(serde_json::Value::as_str)
                .ok_or("mesh.send requires payload.owner")?;
            let message = request
                .payload
                .get("message")
                .and_then(serde_json::Value::as_str)
                .ok_or("mesh.send requires payload.message")?;
            serde_json::to_value(state.root.send(owner.to_string(), message.to_string())?)
        }
        "resources.sample" => serde_json::to_value(resources_sample(&state).await?),
        "resources.set-visible-interest" => {
            let interest = request
                .payload
                .get("interest")
                .and_then(serde_json::Value::as_bool)
                .ok_or("resources.set-visible-interest requires payload.interest")?;
            state.resources.set_monitor_interest(interest);
            Ok(serde_json::Value::Bool(true))
        }
        "gpu.residency.snapshot" => Ok(gpu_residency_snapshot(&state).await?),
        "gpu.residency.setProcessPolicy" => {
            let settings: SetProcessPolicyRequest = serde_json::from_value(request.payload.clone())
                .map_err(|error| format!("Invalid GPU process policy: {error}"))?;
            let manager = Arc::clone(&state.gpu_residency);
            let app = app.clone();
            serde_json::to_value(
                tauri::async_runtime::spawn_blocking(move || manager.apply_policy(&app, settings))
                    .await
                    .map_err(|error| format!("GPU policy worker failed: {error}"))??,
            )
        }
        "gpu.residency.undoProcessPolicy" => {
            let identity = serde_json::from_value(
                request
                    .payload
                    .get("identity")
                    .cloned()
                    .ok_or("gpu.residency.undoProcessPolicy requires payload.identity")?,
            )
            .map_err(|error| format!("Invalid process identity: {error}"))?;
            serde_json::to_value(state.gpu_residency.undo_policy(&app, &identity)?)
        }
        "gpu.residency.removeRule" => {
            let executable_path = request
                .payload
                .get("executablePath")
                .and_then(serde_json::Value::as_str)
                .ok_or("gpu.residency.removeRule requires payload.executablePath")?
                .to_string();
            serde_json::to_value(state.gpu_residency.remove_rule(&app, &executable_path)?)
        }
        "gpu.residency.attachAgent"
        | "gpu.residency.detachAgent"
        | "gpu.residency.applyResourcePolicy"
        | "gpu.residency.forceEvict"
        | "gpu.residency.makeResident" => {
            return Err("The authenticated D3D agent is not installed in this build; process-level telemetry and priorities remain available".into());
        }
        "process.close" | "process.terminate" | "process.terminateTree" => {
            let identity: ProcessIdentity = serde_json::from_value(
                request
                    .payload
                    .get("identity")
                    .cloned()
                    .ok_or("process operation requires payload.identity")?,
            )
            .map_err(|error| format!("Invalid process identity: {error}"))?;
            let operation = request.operation.clone();
            if operation == "process.terminate" || operation == "process.terminateTree" {
                require_native_confirmation(
                    if operation == "process.terminateTree" {
                        "Terminate process tree"
                    } else {
                        "Terminate process"
                    },
                    &format!(
                        "Force terminate PID {}?\n\nExecutable: {}\n\nUnsaved data can be lost. This action cannot be undone.",
                        identity.pid, identity.executable_path
                    ),
                )?;
            }
            let result = tauri::async_runtime::spawn_blocking(move || match operation.as_str() {
                "process.close" => close_process(&identity),
                "process.terminate" => terminate_process(&identity),
                "process.terminateTree" => terminate_process_tree(&identity),
                _ => unreachable!(),
            })
            .await
            .map_err(|error| format!("Process control worker failed: {error}"))??;
            state.runtime.record(
                "process",
                serde_json::json!({
                    "action": result.action,
                    "pid": result.pid,
                    "success": result.success,
                    "requestedCount": result.requested_count,
                    "completedCount": result.completed_count,
                    "failedCount": result.failed_count,
                    "errors": result.errors,
                }),
            );
            serde_json::to_value(result)
        }
        "ccc.status" => {
            let mut status = tauri::async_runtime::spawn_blocking(inspect_shared_daemon)
                .await
                .map_err(|error| format!("CCC status worker failed: {error}"))?;
            if let Some(process) = status.process.as_mut() {
                if let Some((dedicated, shared, instances)) =
                    state.gpu_residency.process_memory(process.pid)
                {
                    process.gpu_memory.dedicated_bytes = dedicated;
                    process.gpu_memory.shared_bytes = shared;
                    process.gpu_memory.instance_count = instances;
                }
            }
            serde_json::to_value(status)
        }
        "ccc.start" | "ccc.stop" | "ccc.restart" => {
            let operation = request.operation.clone();
            if operation != "ccc.start" {
                let current = inspect_shared_daemon();
                require_native_confirmation(
                    if operation == "ccc.stop" {
                        "Stop CCC daemon"
                    } else {
                        "Restart CCC daemon"
                    },
                    &format!(
                        "{} the verified shared CocoIndex daemon?\n\nPID: {}\nExecutable: {}",
                        if operation == "ccc.stop" { "Stop" } else { "Restart" },
                        current.pid.map(|pid| pid.to_string()).unwrap_or_else(|| "not running".into()),
                        current.process.as_ref().map(|process| process.executable_path.as_str()).unwrap_or("not available")
                    ),
                )?;
            }
            let timeout_ms = request
                .payload
                .get("timeoutMs")
                .and_then(serde_json::Value::as_u64);
            let result = tauri::async_runtime::spawn_blocking(move || match operation.as_str() {
                "ccc.start" => start_shared_daemon(timeout_ms),
                "ccc.stop" => stop_shared_daemon(timeout_ms),
                "ccc.restart" => restart_shared_daemon(timeout_ms),
                _ => unreachable!(),
            })
            .await
            .map_err(|error| format!("CCC management worker failed: {error}"))??;
            serde_json::to_value(result)
        }
        "memory.test.status" => serde_json::to_value(memory_test_status(&state).await?),
        "memory.test.start" => {
            let request: MemoryTestRequest = serde_json::from_value(request.payload.clone())
                .map_err(|error| format!("Invalid memory test settings: {error}"))?;
            serde_json::to_value(state.memory_test.start(request)?)
        }
        "memory.test.stop" => serde_json::to_value(state.memory_test.stop()),
        "memory.diagnostic.open" => {
            launch_windows_memory_diagnostic()?;
            state.runtime.record(
                "system",
                serde_json::json!({"action": "windowsMemoryDiagnostic", "opened": true}),
            );
            Ok(serde_json::Value::Null)
        }
        "weather.refresh" => serde_json::to_value(weather_refresh(&state).await?),
        "l2.status" => serde_json::to_value(l2_chat::status()),
        "l2.chat" => {
            let history = request
                .payload
                .get("history")
                .cloned()
                .ok_or_else(|| "l2.chat requires payload.history".to_string())?;
            let history: Vec<l2_chat::L2ChatMessage> =
                serde_json::from_value(history).map_err(|error| format!("Invalid L2 history: {error}"))?;
            let live = request
                .payload
                .get("live")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string();
            serde_json::to_value(l2_chat::chat(history, live).await?)
        }
        "voice.status" => serde_json::to_value(voice::status().await),
        "voice.set_volume" => {
            let volume = request
                .payload
                .get("volume")
                .and_then(serde_json::Value::as_i64)
                .ok_or("voice.set_volume requires payload.volume")?;
            serde_json::to_value(voice::set_volume(volume).await?)
        }
        "voice.stream_start" => {
            let volume = request
                .payload
                .get("volume")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(12);
            let status = tokio::task::spawn_blocking(move || voice_stream::start(volume))
                .await
                .map_err(|error| format!("voice stream worker failed: {error}"))??;
            serde_json::to_value(status)
        }
        "voice.stream_stop" => {
            let status = tokio::task::spawn_blocking(voice_stream::stop)
                .await
                .map_err(|error| format!("voice stream worker failed: {error}"))??;
            serde_json::to_value(status)
        }
        "voice.stream_status" => {
            let status = tokio::task::spawn_blocking(voice_stream::status)
                .await
                .map_err(|error| format!("voice stream worker failed: {error}"))??;
            serde_json::to_value(status)
        }
        "voice.stream_volume" => {
            let volume = request
                .payload
                .get("volume")
                .and_then(serde_json::Value::as_i64)
                .ok_or("voice.stream_volume requires payload.volume")?;
            let reply = tokio::task::spawn_blocking(move || voice_stream::set_volume(volume))
                .await
                .map_err(|error| format!("voice stream worker failed: {error}"))??;
            serde_json::to_value(reply)
        }
        "voice.say" => {
            let text = request
                .payload
                .get("text")
                .and_then(serde_json::Value::as_str)
                .ok_or("voice.say requires payload.text")?
                .to_string();
            let urgent = request
                .payload
                .get("urgent")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let volume = request
                .payload
                .get("volume")
                .and_then(serde_json::Value::as_i64);
            serde_json::to_value(voice::say(&text, urgent, volume).await?)
        }
        "kenultra.load" => serde_json::to_value(kenultra_catalog_load().await?),
        "updates.check" => {
            let update_app = app.clone();
            let status = tauri::async_runtime::spawn_blocking(move || {
                local_update_check(&update_app)
            })
            .await
            .map_err(|error| format!("Update check worker failed: {error}"))??;
            serde_json::to_value(status)
        }
        "updates.install" => {
            local_update_install(&app, &state)?;
            Ok(serde_json::Value::Null)
        }
        "ota.status" => {
            let address = root_address(&state)?;
            let status = tauri::async_runtime::spawn_blocking(move || {
                crate::ota::local_status(&address)
            })
            .await
            .map_err(|error| format!("OTA status worker failed: {error}"))??;
            Ok(status)
        }
        "ota.remoteStatus" => {
            let mac = request
                .payload
                .get("mac")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
                .ok_or("ota.remoteStatus requires a mac payload")?;
            let address = root_address(&state)?;
            let status = tauri::async_runtime::spawn_blocking(move || {
                crate::ota::remote_status(&address, &mac)
            })
            .await
            .map_err(|error| format!("OTA remote status worker failed: {error}"))??;
            Ok(status)
        }
        "ota.upload" => {
            let target = request
                .payload
                .get("target")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
                .ok_or("ota.upload requires a target payload")?;
            let mac = request
                .payload
                .get("mac")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned);
            let path = request
                .payload
                .get("path")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
                .ok_or("ota.upload requires a firmware path payload")?;
            let pin = request
                .payload
                .get("pin")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
                .ok_or("ota.upload requires the OTA PIN")?;
            let address = root_address(&state)?;
            let record_target = target.clone();
            let record_mac = mac.clone();
            let outcome = tauri::async_runtime::spawn_blocking(move || {
                crate::ota::upload(&address, &target, mac.as_deref(), &path, &pin)
            })
            .await
            .map_err(|error| format!("OTA upload worker failed: {error}"))??;
            state.runtime.record(
                "ota",
                serde_json::json!({
                    "operation": "ota.upload",
                    "target": record_target,
                    "mac": record_mac,
                    "ok": true,
                }),
            );
            Ok(outcome)
        }
        "system.rebootToFirmware" => {
            require_native_confirmation(
                "Restart into UEFI firmware",
                "Restart Windows and open UEFI firmware settings? Unsaved work can be lost.",
            )?;
            reboot_to_firmware()?;
            state.runtime.record(
                "system",
                serde_json::json!({"action": "rebootToFirmware", "scheduled": true}),
            );
            Ok(serde_json::Value::Null)
        }
        "system.restart" | "system.shutdown" => {
            let action = request.operation.trim_start_matches("system.");
            require_native_confirmation(
                if action == "restart" { "Restart Windows" } else { "Shut down Windows" },
                &format!(
                    "Schedule Windows {action} in 15 seconds? Unsaved work can be lost."
                ),
            )?;
            schedule_system_power(action)?;
            state.runtime.record(
                "system",
                serde_json::json!({"action": action, "scheduled": true, "delaySeconds": 15}),
            );
            Ok(serde_json::json!({"action": action, "delaySeconds": 15}))
        }
        "system.cancelPower" => {
            cancel_system_power()?;
            state.runtime.record(
                "system",
                serde_json::json!({"action": "cancelPower", "cancelled": true}),
            );
            Ok(serde_json::Value::Null)
        }
        _ => return Err(format!("unknown runtime operation: {}", request.operation)),
    }
    .map_err(|error| error.to_string())?;
    state.runtime.record(
        "dispatch",
        serde_json::json!({"operation": request.operation, "ok": true}),
    );
    Ok(result)
}

fn sync_runtime_lifecycle(state: &AppState) {
    let monitor_state = state.runtime.module_state("monitor");
    state
        .resources
        .set_enabled(matches!(monitor_state.as_str(), "active" | "background"));
    state
        .resources
        .set_profile_interval_ms(state.runtime.telemetry_interval_ms());
}

fn start_background_schedulers(
    app: AppHandle,
    runtime: Arc<RuntimeController>,
    serial: SerialService,
    weather_state: Arc<Mutex<Option<WeatherSnapshot>>>,
) {
    let weather_app = app.clone();
    let weather_runtime = Arc::clone(&runtime);
    let scheduler_weather_state = Arc::clone(&weather_state);
    let scheduler_serial = serial.clone();
    let _ = thread::Builder::new()
        .name("keemash-weather-scheduler".into())
        .spawn(move || loop {
            let weather_active = matches!(
                weather_runtime.module_state("main").as_str(),
                "active" | "background"
            ) && weather_runtime.capability_granted("main", "weather.read")
                && weather_runtime.capability_granted("main", "network.external");
            match weather_active
                .then(|| tauri::async_runtime::block_on(weather::fetch_weather()))
                .transpose()
            {
                Ok(None) => {}
                Ok(Some(snapshot)) => {
                    *scheduler_weather_state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(snapshot.clone());
                    let _ = publish_mixer_weather(&scheduler_serial, &scheduler_weather_state);
                    weather_runtime.record(
                        "telemetry",
                        serde_json::json!({"source": "weather", "snapshot": &snapshot}),
                    );
                    let _ = weather_app.emit("weather-snapshot", snapshot);
                }
                Err(error) => weather_runtime.record(
                    "runtime-error",
                    serde_json::json!({"source": "weather", "error": error}),
                ),
            }
            thread::sleep(Duration::from_secs(10 * 60));
        });

    let heartbeat_runtime = Arc::clone(&runtime);
    let _ = thread::Builder::new()
        .name("keemash-mixer-weather".into())
        .spawn(move || loop {
            thread::sleep(Duration::from_secs(30));
            if let Err(error) = publish_mixer_weather(&serial, &weather_state) {
                heartbeat_runtime.record(
                    "runtime-error",
                    serde_json::json!({"source": "mixer-weather", "error": error}),
                );
            }
        });

    let update_app = app;
    let _ = thread::Builder::new()
        .name("keemash-update-scheduler".into())
        .spawn(move || loop {
            match local_update_check(&update_app) {
                Ok(status) => {
                    runtime.record(
                        "telemetry",
                        serde_json::json!({"source": "updates", "snapshot": &status}),
                    );
                    let _ = update_app.emit("update-status", status);
                }
                Err(error) => runtime.record(
                    "runtime-error",
                    serde_json::json!({"source": "updates", "error": error}),
                ),
            }
            thread::sleep(Duration::from_secs(60));
        });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // TelemetryStream ops debug marker: proves the --start-hidden branch is
    // reachable in the built binary (temporarily also from release builds).
    if std::env::args().any(|arg| arg == "--start-hidden") {
        let _ = std::fs::write(
            r"C:\mtk-job\start-hidden.marker",
            "hit
",
        );
    }
    let resources = Arc::new(ResourceMonitor::default());
    let gpu_residency = Arc::new(GpuResidencyManager::default());
    let graphics = Arc::new(GraphicsRuntimeManager::default());
    let memory_test = Arc::new(MemoryTestController::default());
    let runtime = Arc::new(RuntimeController::default());
    let weather_state = Arc::new(Mutex::new(None));
    let serial = SerialService::default();
    let root = RootService::default();
    let l2_tray_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let app = tauri::Builder::default()
        // Single instance must stay the first registered plugin. A second
        // launch focuses the existing window instead of racing a second
        // process for the mesh link.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            show_main_window(app, false);
        }))
        .plugin(tauri_plugin_store::Builder::default().build())
        .manage(AppState {
            serial: serial.clone(),
            root: root.clone(),
            l2_tray: Arc::clone(&l2_tray_flag),
            weather: Arc::clone(&weather_state),
            resources: Arc::clone(&resources),
            gpu_residency: Arc::clone(&gpu_residency),
            graphics: Arc::clone(&graphics),
            memory_test: Arc::clone(&memory_test),
            runtime: Arc::clone(&runtime),
        })
        .setup(move |app| {
            runtime.load(app.handle())?;
            graphics.initialize(runtime.master_gpu_luid());
            gpu_residency.load(app.handle())?;
            resources.start(app.handle().clone(), Arc::clone(&runtime))?;
            gpu_residency.start(Arc::clone(&resources))?;
            let monitor_state = runtime.module_state("monitor");
            resources.set_enabled(matches!(monitor_state.as_str(), "active" | "background"));
            start_background_schedulers(
                app.handle().clone(),
                Arc::clone(&runtime),
                serial.clone(),
                Arc::clone(&weather_state),
            );
            root.start(app.handle().clone())?;
            if install_l2_tray(app.handle(), &root).is_some() {
                l2_tray_flag.store(true, std::sync::atomic::Ordering::Release);
            }
            // KEEMASH_START_HIDDEN=1 boots straight to tray (background
            // mode from the first frame): no window flash over whatever the
            // user is watching. The tray "Показати" restores it normally.
            let start_hidden = std::env::args().any(|arg| arg == "--start-hidden");
            if start_hidden {
                START_HIDDEN_LATCH.store(true, std::sync::atomic::Ordering::Release);
            }
            // Kiosk data feed: the daemon owns the agent lifecycle.
            #[cfg(windows)]
            spawn_kiosk_agent_if_needed();
            if let Some(window) = app.get_webview_window("main") {
                if start_hidden {
                    L2_HIDDEN.store(true, std::sync::atomic::Ordering::Release);
                    l2_apply_background(app.handle(), true);
                    let _ = window.hide();
                    let _ = app.handle().emit("l2-visibility", false);
                    // Bulletproof hidden boot: plugins, webview load events,
                    // helper spawns and updater relaunches have all been
                    // observed/rationalized to show windows. For the first
                    // 10 s re-hide within 500 ms of any show, unless the
                    // user (or the app) explicitly requested the window.
                    HIDDEN_BOOT_GUARDED.store(true, std::sync::atomic::Ordering::Release);
                    let guard = window.clone();
                    let guard_app = app.handle().clone();
                    thread::spawn(move || {
                        for _ in 0..20 {
                            thread::sleep(Duration::from_millis(500));
                            if !START_HIDDEN_LATCH.load(std::sync::atomic::Ordering::Acquire) {
                                break;
                            }
                            if guard.is_visible().unwrap_or(false) {
                                let _ = guard.hide();
                                L2_HIDDEN.store(true, std::sync::atomic::Ordering::Release);
                                l2_apply_background(&guard_app, true);
                                let _ = guard_app.emit("l2-visibility", false);
                            }
                        }
                        // Boot settled: a second launch (user double-click)
                        // may show the window normally again.
                        HIDDEN_BOOT_GUARDED.store(false, std::sync::atomic::Ordering::Release);
                    });
                } else {
                    let _ = window.show();
                    let fallback = window.clone();
                    thread::spawn(move || {
                        thread::sleep(Duration::from_secs(5));
                        if !fallback.is_visible().unwrap_or(false) {
                            let _ = fallback.show();
                        }
                    });
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            runtime_bootstrap,
            runtime_apply_action,
            runtime_dispatch,
            graphics_runtime_status,
            admin_graphics_set_master,
            admin_graphics_restart,
            admin_gpu_set_process_policy,
            admin_gpu_undo_process_policy,
            admin_gpu_remove_rule,
            admin_process_close,
            admin_process_terminate,
            admin_process_terminate_tree,
            admin_ccc_start,
            admin_ccc_stop,
            admin_ccc_restart,
            admin_memory_test_start,
            admin_memory_test_stop,
            admin_memory_diagnostic_open,
            admin_update_install,
            admin_ota_upload,
            admin_system_reboot_to_firmware,
            admin_system_restart,
            admin_system_shutdown,
            admin_system_cancel_power,
            runtime_history,
            frontend_ready,
            l2_query_visibility,
            mesh_status,
            mesh_open_task_monitor,
            mesh_pair,
            mesh_revoke,
            mesh_send,
        ])
        // L2 background mode: closing the main window hides it instead of
        // exiting, so the root service keeps its mesh link while hidden.
        // The tray (or a second launch, or tray "Вийти") restores/exits.
        .on_window_event(|window, event| {
            match event {
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    let has_tray = window
                        .app_handle()
                        .try_state::<AppState>()
                        .map(|state| state.l2_tray.load(std::sync::atomic::Ordering::Acquire))
                        .unwrap_or(false);
                    if has_tray && window.label() == "main" {
                        api.prevent_close();
                        L2_HIDDEN.store(true, std::sync::atomic::Ordering::Release);
                        l2_apply_background(window.app_handle(), true);
                        let _ = window.hide();
                        let _ = window.app_handle().emit("l2-visibility", false);
                    }
                }
                tauri::WindowEvent::Focused(true)
                    if L2_HIDDEN.swap(false, std::sync::atomic::Ordering::AcqRel) =>
                {
                    // External shows (Win32 ShowWindow from the elevated
                    // admin bridge) bypass show_main_window; the frontend
                    // would keep its hidden-mode workload gated off. Focus
                    // implies visible: sync the L2 state exactly once per
                    // hidden->visible transition.
                    //
                    // Exception: a --start-hidden boot still receives an
                    // initial OS focus grant (a freshly launched process is
                    // a foreground candidate). That is boot noise, not an
                    // external show: showing here would flash the window
                    // over whatever the user watches AND clear the hidden
                    // latch, killing the boot re-hide guard. Restore the
                    // hidden flag and let the guard finish its 10 s window.
                    if HIDDEN_BOOT_GUARDED.load(std::sync::atomic::Ordering::Acquire) {
                        L2_HIDDEN.store(true, std::sync::atomic::Ordering::Release);
                    } else {
                        show_main_window(window.app_handle(), true);
                    }
                }
                _ => {}
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building KeeMASH");

    app.run(|handle, event| {
        if let RunEvent::Exit = event {
            let state = handle.state::<AppState>();
            state.root.stop();
            state.gpu_residency.stop();
            state.resources.stop();
            let _ = state.serial.send("mixer.weather:off".into());
            let _ = state.serial.close(handle);
        }
    });
}

#[cfg(test)]
mod kenultra_tests {
    use super::{
        installer_sha256, is_admin_operation, mixer_weather_command, resolve_local_update,
        validate_kenultra_catalog,
    };
    use crate::local_updater::{sign_manifest_for_test, LocalUpdateManifest};
    use serde_json::json;
    use std::fs;

    #[test]
    fn formats_bounded_mixer_weather_commands() {
        assert_eq!(mixer_weather_command(Some(42.4)), "mixer.weather:42");
        assert_eq!(mixer_weather_command(Some(99.6)), "mixer.weather:100");
        assert_eq!(mixer_weather_command(None), "mixer.weather:?");
        assert_eq!(mixer_weather_command(Some(-1.0)), "mixer.weather:?");
        assert_eq!(mixer_weather_command(Some(101.0)), "mixer.weather:?");
        assert_eq!(mixer_weather_command(Some(f64::NAN)), "mixer.weather:?");
    }

    #[test]
    fn accepts_only_read_only_sanitized_catalogs() {
        let valid = json!({"safety":{"mode":"read-only-simulation","firmwareWrite":false,"rawFirmwareIncluded":false,"privateInventoryIncluded":false},"nodes":[],"edges":[]});
        assert!(validate_kenultra_catalog(&valid).is_ok());
        let writable = json!({"safety":{"mode":"read-only-simulation","firmwareWrite":true,"rawFirmwareIncluded":false,"privateInventoryIncluded":false},"nodes":[],"edges":[]});
        assert!(validate_kenultra_catalog(&writable).is_err());
    }

    #[test]
    fn separates_administrative_runtime_operations() {
        assert!(is_admin_operation("process.terminate"));
        assert!(is_admin_operation("updates.install"));
        assert!(is_admin_operation("system.shutdown"));
        assert!(!is_admin_operation("resources.sample"));
        assert!(!is_admin_operation("updates.check"));
        assert!(!is_admin_operation("serial.status"));
    }

    #[test]
    fn local_update_rejects_traversal_and_accepts_hashed_newer_build() {
        let root = std::env::temp_dir().join(format!("keemash-update-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("0.3.0")).unwrap();
        let installer = root.join("0.3.0/KeeMASH_0.3.0_setup.exe");
        fs::write(&installer, b"test installer").unwrap();
        let sha256 = installer_sha256(&installer).unwrap();
        let mut manifest = LocalUpdateManifest {
            schema_version: 2,
            version: "0.3.0".into(),
            published_at: "2026-07-18T00:00:00Z".into(),
            installer: "0.3.0/KeeMASH_0.3.0_setup.exe".into(),
            sha256,
            bytes: 14,
            channel: "stable".into(),
            signature: String::new(),
        };
        sign_manifest_for_test(&mut manifest);
        fs::write(
            root.join("latest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        assert!(resolve_local_update(&root, "0.2.0").unwrap().is_some());
        assert!(resolve_local_update(&root, "0.3.0").unwrap().is_none());

        manifest.installer = "../outside.exe".into();
        sign_manifest_for_test(&mut manifest);
        fs::write(
            root.join("latest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        assert!(resolve_local_update(&root, "0.2.0").is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
