//! %APPDATA%\com.ahmad.incomeladder\dashboard.json: settings for everything that isn't the ladder.
//! Missing keys are filled from DEFAULTS on every read, so old files keep working as sections grow.

use std::{fs, path::PathBuf};

use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

fn defaults() -> Value {
    let home = std::env::var("USERPROFILE").unwrap_or_default();
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    json!({
        // monitor name from Tauri; null = the right-most screen
        "window": { "monitor": null },
        "prayer": {
            "locationMode": "city",          // "city" | "coords"
            "city": "Dubai",
            "country": "United Arab Emirates",
            "latitude": 25.2048,
            "longitude": 55.2708,
            "method": null,                  // AlAdhan method id; null = let AlAdhan pick for the location
            "school": 0,                     // 0 Shafi/standard, 1 Hanafi
            "iqamahOffsets": { "Fajr": 25, "Dhuhr": 20, "Asr": 20, "Maghrib": 5, "Isha": 20 },
            "corrections": { "Fajr": 0, "Dhuhr": 0, "Asr": 0, "Maghrib": 0, "Isha": 0 },
            "sound": "notification",         // "notification" | "full"
            "muted": false,
            "adhanFile": null,               // full Adhan audio file; null = the bundled 10 s cue
            "iqamahAlerts": true,
            "iqamahPopup": 5                 // minutes before the Iqamah the pop-up shows; 0 = off
        },
        "ui": { "theme": "color" },          // "color" | "dark"
        "pomodoro": { "focus": 25, "shortBreak": 5, "longBreak": 15, "longEvery": 4, "sound": true },
        "quota": { "refreshMinutes": 5 },
        "recorder": {
            "python": format!("{local}\\Programs\\Python\\Python312\\pythonw.exe"),
            "script": format!("{home}\\tempapps\\meeting-recorder\\run.pyw"),
            "port": 47654
        }
    })
}

/// Fill anything `target` lacks from `base`, recursively. Values already in `target` win.
fn fill_missing(target: &mut Value, base: &Value) {
    if let (Value::Object(t), Value::Object(b)) = (target, base) {
        for (k, bv) in b {
            match t.get_mut(k) {
                Some(tv) => fill_missing(tv, bv),
                None => {
                    t.insert(k.clone(), bv.clone());
                }
            }
        }
    }
}

/// Set `pointer` (e.g. "/prayer/muted") to `value`, creating parent objects as needed.
pub fn set_pointer(doc: &mut Value, pointer: &str, value: Value) -> Result<(), String> {
    let parts: Vec<&str> = pointer.trim_start_matches('/').split('/').filter(|p| !p.is_empty()).collect();
    let Some((last, parents)) = parts.split_last() else { return Err("empty settings path".into()) };
    let mut cur = doc;
    for p in parents {
        if !cur.is_object() {
            *cur = json!({});
        }
        cur = cur.as_object_mut().unwrap().entry(p.to_string()).or_insert_with(|| json!({}));
    }
    if !cur.is_object() {
        *cur = json!({});
    }
    cur.as_object_mut().unwrap().insert(last.to_string(), value);
    Ok(())
}

pub fn path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("dashboard.json");
    if !path.exists() {
        // first run: carry the old prayer app's location, method and offsets over
        let mut doc = json!({});
        if let Some(prayer) = crate::prayer::legacy_settings() {
            doc["prayer"] = prayer;
        }
        fill_missing(&mut doc, &defaults());
        let text = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
        fs::write(&path, text + "\n").map_err(|e| e.to_string())?;
    }
    Ok(path)
}

pub fn read(app: &AppHandle) -> Result<Value, String> {
    let text = fs::read_to_string(path(app)?).map_err(|e| e.to_string())?;
    let mut doc: Value =
        serde_json::from_str(&text).map_err(|e| format!("dashboard.json is not valid JSON: {e}"))?;
    fill_missing(&mut doc, &defaults());
    Ok(doc)
}

pub fn get(app: &AppHandle, pointer: &str) -> Option<Value> {
    read(app).ok()?.pointer(pointer).cloned()
}

pub fn set(app: &AppHandle, pointer: &str, value: Value) -> Result<(), String> {
    let p = path(app)?;
    let text = fs::read_to_string(&p).map_err(|e| e.to_string())?;
    let mut doc: Value =
        serde_json::from_str(&text).map_err(|e| format!("dashboard.json is not valid JSON: {e}"))?;
    set_pointer(&mut doc, pointer, value)?;
    let out = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
    fs::write(&p, out + "\n").map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_settings(app: AppHandle) -> Result<Value, String> {
    read(&app)
}

#[tauri::command]
pub fn set_setting(app: AppHandle, pointer: String, value: Value) -> Result<(), String> {
    set(&app, &pointer, value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_keeps_existing_and_adds_missing() {
        let mut doc = json!({ "prayer": { "muted": true }, "extra": 1 });
        fill_missing(&mut doc, &defaults());
        assert_eq!(doc["prayer"]["muted"], true);
        assert_eq!(doc["prayer"]["sound"], "notification");
        assert_eq!(doc["pomodoro"]["focus"], 25);
        assert_eq!(doc["extra"], 1);
    }

    #[test]
    fn set_pointer_creates_parents() {
        let mut doc = json!({});
        set_pointer(&mut doc, "/a/b/c", json!(3)).unwrap();
        assert_eq!(doc["a"]["b"]["c"], 3);
        set_pointer(&mut doc, "/a/b/c", json!(4)).unwrap();
        assert_eq!(doc["a"]["b"]["c"], 4);
        assert!(set_pointer(&mut doc, "/", json!(1)).is_err());
    }
}
