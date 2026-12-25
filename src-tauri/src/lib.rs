mod home;
mod prayer;
mod quota;
mod settings;

use std::{
    fs,
    net::{SocketAddr, TcpStream},
    os::windows::process::CommandExt,
    path::PathBuf,
    process::Command,
    time::Duration,
};

use serde_json::Value;
use tauri::{
    menu::{CheckMenuItemBuilder, MenuBuilder, MenuItemBuilder},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, Monitor, WebviewUrl, WebviewWindowBuilder, WindowEvent,
};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

const DEFAULT_LADDER: &str = include_str!("../default-ladder.json");
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// %APPDATA%\com.ahmad.incomeladder\ladder.json — created from the default on first run.
fn ladder_path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("ladder.json");
    if !path.exists() {
        fs::write(&path, DEFAULT_LADDER).map_err(|e| e.to_string())?;
    }
    Ok(path)
}

/// Change one top-level field and keep everything else in the file as it was.
fn patch_json(text: &str, pointer: &str, value: Value) -> Result<String, String> {
    let mut doc: Value =
        serde_json::from_str(text).map_err(|e| format!("ladder.json is not valid JSON: {e}"))?;
    let (parent, key) = pointer.rsplit_once('/').unwrap_or(("", pointer));
    let target = if parent.is_empty() { Some(&mut doc) } else { doc.pointer_mut(parent) };
    match target {
        Some(Value::Object(map)) => {
            map.insert(key.to_string(), value);
        }
        _ => {
            // missing parent object (e.g. no "settings" yet): create it
            let obj = doc.as_object_mut().ok_or("ladder.json must be an object")?;
            let name = parent.trim_start_matches('/');
            obj.entry(name).or_insert_with(|| Value::Object(Default::default()));
            obj[name][key] = value;
        }
    }
    serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())
}

fn update_ladder(app: &AppHandle, pointer: &str, value: Value) -> Result<(), String> {
    let path = ladder_path(app)?;
    let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let out = patch_json(&text, pointer, value)?;
    fs::write(&path, out + "\n").map_err(|e| e.to_string())
}

#[tauri::command]
fn read_ladder(app: AppHandle) -> Result<String, String> {
    fs::read_to_string(ladder_path(&app)?).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_current(app: AppHandle, amount: u64) -> Result<(), String> {
    update_ladder(&app, "/current", Value::from(amount))
}

// ---------- meeting recorder (Python, runs on its own; we only make sure it's up) ----------

fn recorder_port(app: &AppHandle) -> u16 {
    settings::get(app, "/recorder/port").and_then(|v| v.as_u64()).unwrap_or(47654) as u16
}

/// True when the recorder answers; otherwise starts it headless and returns false.
#[tauri::command]
fn recorder_ensure(app: AppHandle) -> Result<bool, String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], recorder_port(&app)));
    if TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok() {
        return Ok(true);
    }
    let python = settings::get(&app, "/recorder/python").and_then(|v| v.as_str().map(String::from));
    let script = settings::get(&app, "/recorder/script").and_then(|v| v.as_str().map(String::from));
    let (Some(python), Some(script)) = (python, script) else {
        return Err("recorder python/script not set in dashboard.json".into());
    };
    let dir = PathBuf::from(&script).parent().map(PathBuf::from).unwrap_or_default();
    Command::new(&python)
        .arg(&script)
        .arg("--dashboard")
        .current_dir(dir)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("could not start the recorder ({python}): {e}"))?;
    Ok(false)
}

// ---------- Adhan audio ----------

/// Bytes of the full Adhan file from dashboard.json (/prayer/adhanFile).
#[tauri::command]
fn read_adhan_audio(app: AppHandle) -> Result<tauri::ipc::Response, String> {
    let path = settings::get(&app, "/prayer/adhanFile")
        .and_then(|v| v.as_str().map(String::from))
        .ok_or("no Adhan file chosen")?;
    let bytes = fs::read(&path).map_err(|e| format!("{path}: {e}"))?;
    Ok(tauri::ipc::Response::new(bytes))
}

/// File picker for the full Adhan; saves the choice. Returns the path, or None if cancelled.
#[tauri::command]
async fn pick_adhan_file(app: AppHandle) -> Result<Option<String>, String> {
    let picked = app
        .dialog()
        .file()
        .set_title("Choose the full Adhan audio")
        .add_filter("Audio", &["mp3", "wav", "m4a", "ogg", "aac"])
        .blocking_pick_file();
    let Some(file) = picked else { return Ok(None) };
    let path = file.into_path().map_err(|e| e.to_string())?.to_string_lossy().to_string();
    settings::set(&app, "/prayer/adhanFile", Value::from(path.clone()))?;
    Ok(Some(path))
}

// ---------- window: fills one whole screen ----------

fn monitors_left_to_right(app: &AppHandle) -> Vec<Monitor> {
    let Some(win) = app.get_webview_window("main") else { return vec![] };
    let mut list = win.available_monitors().unwrap_or_default();
    list.sort_by_key(|m| m.position().x);
    list
}

/// Cover the work area of the saved monitor (or the right-most one when unset / unplugged).
fn place_window(app: &AppHandle) {
    let Some(win) = app.get_webview_window("main") else { return };
    let monitors = monitors_left_to_right(app);
    let wanted = settings::get(app, "/window/monitor").and_then(|v| v.as_str().map(String::from));
    let target = wanted
        .and_then(|name| monitors.iter().find(|m| m.name() == Some(&name)))
        .or_else(|| monitors.last());
    let Some(mon) = target else { return };
    let area = mon.work_area();
    let _ = win.set_position(area.position);
    let _ = win.set_size(area.size);
    // moving between screens with different scaling resizes the window; size it again once it's there
    let _ = win.set_size(area.size);
}

fn next_screen(app: &AppHandle) {
    let monitors = monitors_left_to_right(app);
    if monitors.is_empty() {
        return;
    }
    let current = app.get_webview_window("main").and_then(|w| w.current_monitor().ok().flatten());
    let idx = current
        .and_then(|c| monitors.iter().position(|m| m.name() == c.name()))
        .map(|i| (i + 1) % monitors.len())
        .unwrap_or(0);
    if let Some(name) = monitors[idx].name() {
        let _ = settings::set(app, "/window/monitor", Value::from(name.clone()));
    }
    place_window(app);
}

fn show_main(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}

/// Minimize the whole dashboard. It normally has no taskbar button, so it gets one while it's
/// minimized (the tray icon brings it back too); `on_window_event` hides the button again on restore.
#[tauri::command]
fn minimize_dashboard(app: AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.set_skip_taskbar(false);
        let _ = win.minimize();
    }
}

// ---------- Iqamah pop-up: a small card on the side of the main screen ----------

/// Every webview shares one WebView2 environment, so this must match the main window's args
/// (tauri.conf.json). No timer throttling: prayer alerts must stay on time while it's minimized.
const BROWSER_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,IntensiveWakeUpThrottling \
     --disable-background-timer-throttling --autoplay-policy=no-user-gesture-required";
const POPUP_W: f64 = 400.0;
const POPUP_H: f64 = 200.0;

/// Show the Iqamah reminder at the right edge of the primary screen, above everything, without
/// taking the keyboard focus. `iqamah` is epoch ms. A newer reminder replaces an open one.
/// Async: building a window inside a sync command deadlocks WebView2 on Windows.
#[tauri::command]
async fn show_iqamah_popup(app: AppHandle, name: String, iqamah: f64) -> Result<(), String> {
    if let Some(old) = app.get_webview_window("iqamah") {
        let _ = old.destroy();
    }
    let mon = app
        .primary_monitor()
        .ok()
        .flatten()
        .or_else(|| monitors_left_to_right(&app).into_iter().next())
        .ok_or("no screen found")?;
    let area = mon.work_area();
    let scale = mon.scale_factor();
    // logical units of that screen; tao turns them back into its pixels
    let x = (area.position.x as f64 + area.size.width as f64) / scale - POPUP_W;
    let y = (area.position.y as f64 + area.size.height as f64 * 0.12) / scale;
    let data = serde_json::json!({ "name": name, "iqamah": iqamah });
    // built visible: tao only skips focusing a window that is shown while it's being created
    WebviewWindowBuilder::new(&app, "iqamah", WebviewUrl::App("popup.html".into()))
        .title("Iqamah")
        .initialization_script(format!("window.__IQAMAH__ = {data};"))
        .inner_size(POPUP_W, POPUP_H)
        .position(x, y)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .visible(true)
        .additional_browser_args(BROWSER_ARGS)
        .build()
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
fn close_iqamah_popup(app: AppHandle) {
    if let Some(win) = app.get_webview_window("iqamah") {
        let _ = win.destroy();
    }
}

fn open_file(app: &AppHandle, path: Result<PathBuf, String>) {
    if let Ok(p) = path {
        let _ = app.opener().open_path(p.to_string_lossy(), None::<&str>);
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, None))
        .manage(quota::QuotaCache::default())
        .invoke_handler(tauri::generate_handler![
            read_ladder,
            set_current,
            settings::get_settings,
            settings::set_setting,
            prayer::get_prayer_day,
            quota::get_quota,
            recorder_ensure,
            read_adhan_audio,
            pick_adhan_file,
            show_iqamah_popup,
            close_iqamah_popup,
            minimize_dashboard,
            home::kettle_status,
            home::kettle_set,
        ])
        .setup(|app| {
            let handle = app.handle().clone();
            place_window(&handle);
            show_main(&handle);

            let edit = MenuItemBuilder::with_id("edit", "Edit amount…").build(app)?;
            let open = MenuItemBuilder::with_id("open", "Open ladder.json").build(app)?;
            let open_settings = MenuItemBuilder::with_id("settings", "Open dashboard.json").build(app)?;
            let screen = MenuItemBuilder::with_id("screen", "Move to next screen").build(app)?;
            let auto = CheckMenuItemBuilder::with_id("auto", "Start with Windows")
                .checked(app.autolaunch().is_enabled().unwrap_or(false))
                .build(app)?;
            let quit = MenuItemBuilder::with_id("quit", "Quit").build(app)?;
            let menu = MenuBuilder::new(app)
                .items(&[&edit, &open, &open_settings])
                .separator()
                .items(&[&screen, &auto])
                .separator()
                .item(&quit)
                .build()?;

            let auto_item = auto.clone();
            TrayIconBuilder::with_id("main")
                .icon(app.default_window_icon().unwrap().clone())
                .tooltip("Income Ladder")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(move |app, event| match event.id().as_ref() {
                    "edit" => {
                        show_main(app);
                        let _ = app.emit_to("main", "edit-amount", ());
                    }
                    "open" => open_file(app, ladder_path(app)),
                    "settings" => open_file(app, settings::path(app)),
                    "screen" => next_screen(app),
                    "auto" => {
                        let al = app.autolaunch();
                        let _ = if auto_item.is_checked().unwrap_or(false) { al.enable() } else { al.disable() };
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main(tray.app_handle());
                    }
                })
                .build(app)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return; // the Iqamah pop-up just closes
            }
            match event {
                // Alt+F4 hides the dashboard; Quit lives in the tray menu
                WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    let _ = window.hide();
                }
                // back from minimized: drop the taskbar button `minimize_dashboard` added
                WindowEvent::Resized(_) if !window.is_minimized().unwrap_or(true) => {
                    let _ = window.set_skip_taskbar(true);
                }
                _ => {}
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patch_keeps_other_fields() {
        let out = patch_json(r#"{"current":1,"goal":10000,"milestones":[1,2]}"#, "/current", 2800.into()).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["current"], 2800);
        assert_eq!(v["goal"], 10000);
        assert_eq!(v["milestones"], serde_json::json!([1, 2]));
    }

    #[test]
    fn patch_creates_missing_settings() {
        let out = patch_json(r#"{"current":1}"#, "/settings/alwaysOnTop", true.into()).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["settings"]["alwaysOnTop"], true);
    }

    #[test]
    fn patch_rejects_broken_json() {
        assert!(patch_json("{ nope", "/current", 1.into()).is_err());
    }

    #[test]
    fn default_ladder_is_valid() {
        let v: Value = serde_json::from_str(DEFAULT_LADDER).unwrap();
        assert_eq!(v["current"], 2800);
        assert_eq!(v["goal"], 10000);
    }
}
