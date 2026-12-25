//! Prayer times from AlAdhan (https://api.aladhan.com), cached per day on disk.
//! CONTRACT (the frontend depends on these shapes; keep them):
//!   get_prayer_day(date: "YYYY-MM-DD") -> PrayerDay
//!   legacy_settings() -> prayer section imported from the old WindowsPrayerTime app, if any
//!
//! Ported from D:\Apps\WindowsPrayerTime\Services\AladhanPrayerTimesService.cs. Differences:
//! - the cache holds the raw API times, so changing `corrections` never needs a refetch
//! - a cached day is good forever (the old app refetched after 18 hours)

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PrayerTime {
    /// "Fajr" | "Sunrise" | "Dhuhr" | "Asr" | "Maghrib" | "Isha"
    pub name: String,
    /// "HH:MM", 24-hour, local time, per-prayer corrections already applied
    pub time: String,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Hijri {
    pub day: u32,
    pub month_en: String,
    pub month_ar: String,
    pub year: u32,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PrayerDay {
    /// "YYYY-MM-DD"
    pub date: String,
    /// e.g. "Dubai, United Arab Emirates"
    pub location: String,
    /// e.g. "Dubai (experimental)"
    pub method: String,
    pub hijri: Option<Hijri>,
    /// Fajr, Sunrise, Dhuhr, Asr, Maghrib, Isha, in that order
    pub times: Vec<PrayerTime>,
    /// served from the on-disk cache rather than a fresh request
    pub from_cache: bool,
    /// the request failed and these are from another day's cache (best effort)
    pub stale: bool,
}

/// The six times we return, in order. Sunrise is never corrected (same as the old app).
const NAMES: [&str; 6] = ["Fajr", "Sunrise", "Dhuhr", "Asr", "Maghrib", "Isha"];

// ---------------------------------------------------------------- legacy import

/// Prayer section for a brand-new dashboard.json, built from
/// %APPDATA%\WindowsPrayerTime\settings.json when it exists. Shape: see settings::defaults()["prayer"].
pub fn legacy_settings() -> Option<Value> {
    let path = PathBuf::from(std::env::var("APPDATA").ok()?).join("WindowsPrayerTime").join("settings.json");
    legacy_from_json(&fs::read_to_string(path).ok()?)
}

/// The mapping itself, on the settings.json text. Only keys that were found are included.
fn legacy_from_json(text: &str) -> Option<Value> {
    let old: Value = serde_json::from_str(text).ok()?;
    let old = old.as_object()?;
    let mut out = serde_json::Map::new();

    // the old app has Auto (IP lookup), City and Coordinates; Auto kept its result in Latitude/Longitude
    if let Some(mode) = old.get("LocationMode").and_then(Value::as_str) {
        let mode = if mode.eq_ignore_ascii_case("City") { "city" } else { "coords" };
        out.insert("locationMode".into(), json!(mode));
    }
    for (from, to) in [("City", "city"), ("Country", "country")] {
        if let Some(s) = old.get(from).and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
            out.insert(to.into(), json!(s));
        }
    }
    for (from, to) in [("Latitude", "latitude"), ("Longitude", "longitude")] {
        if let Some(n) = old.get(from).filter(|v| v.is_number()) {
            out.insert(to.into(), n.clone());
        }
    }
    match old.get("UseAutomaticCalculationMethod").and_then(Value::as_bool) {
        Some(true) => {
            out.insert("method".into(), Value::Null);
        }
        Some(false) => {
            if let Some(m) = old.get("CalculationMethod").and_then(Value::as_i64) {
                out.insert("method".into(), json!(m));
            }
        }
        None => {}
    }
    if let Some(s) = old.get("School").and_then(Value::as_i64) {
        out.insert("school".into(), json!(s));
    }
    for (from, to) in [("IqamahOffsetsMinutes", "iqamahOffsets"), ("PrayerAdjustmentsMinutes", "corrections")] {
        if let Some(map) = old.get(from).and_then(Value::as_object) {
            let ints: serde_json::Map<String, Value> =
                map.iter().filter(|(_, v)| v.is_i64()).map(|(k, v)| (k.clone(), v.clone())).collect();
            out.insert(to.into(), Value::Object(ints));
        }
    }
    if old.get("SoundEnabled").and_then(Value::as_bool) == Some(false) {
        out.insert("muted".into(), json!(true));
    }
    if let Some(b) = old.get("IqamahAlertsEnabled").and_then(Value::as_bool) {
        out.insert("iqamahAlerts".into(), json!(b));
    }
    Some(Value::Object(out))
}

// ---------------------------------------------------------------- settings

/// What we need from the `prayer` settings section.
#[derive(Clone)]
struct Config {
    coords: bool,
    city: String,
    country: String,
    latitude: f64,
    longitude: f64,
    /// None = let AlAdhan pick for the location
    method: Option<i64>,
    school: i64,
    corrections: BTreeMap<String, i64>,
}

impl Config {
    fn from_settings(prayer: &Value) -> Config {
        let text = |key: &str, default: &str| {
            prayer[key].as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(default).to_string()
        };
        let corrections = prayer["corrections"]
            .as_object()
            .map(|m| m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_i64()?))).collect())
            .unwrap_or_default();
        Config {
            coords: prayer["locationMode"].as_str() == Some("coords"),
            city: text("city", "Dubai"),
            country: text("country", "United Arab Emirates"),
            latitude: prayer["latitude"].as_f64().unwrap_or(25.2048).clamp(-90.0, 90.0),
            longitude: prayer["longitude"].as_f64().unwrap_or(55.2708).clamp(-180.0, 180.0),
            method: prayer["method"].as_i64().filter(|m| *m >= 0),
            school: if prayer["school"].as_i64() == Some(1) { 1 } else { 0 },
            corrections,
        }
    }

    /// "Dubai, United Arab Emirates" or "25.07, 55.30"
    fn label(&self) -> String {
        if self.coords {
            format!("{:.2}, {:.2}", self.latitude, self.longitude)
        } else {
            format!("{}, {}", self.city, self.country)
        }
    }

    /// Everything that changes the raw API answer (not the corrections), as one cache-file-name part.
    fn key(&self) -> String {
        let place = if self.coords {
            format!("coords|{}|{}", num(self.latitude), num(self.longitude))
        } else {
            format!("city|{}|{}", self.city, self.country)
        };
        let method = self.method.map_or("auto".to_string(), |m| m.to_string());
        sanitize(&format!("{place}|m-{method}|s{}", self.school))
    }

    /// AlAdhan request URL for one day.
    fn url(&self, date: NaiveDate) -> String {
        let day = date.format("%d-%m-%Y");
        let mut query: Vec<(&str, String)> = Vec::new();
        let path = if self.coords {
            query.push(("latitude", num(self.latitude)));
            query.push(("longitude", num(self.longitude)));
            "timings"
        } else {
            query.push(("city", self.city.clone()));
            query.push(("country", self.country.clone()));
            "timingsByCity"
        };
        if let Some(m) = self.method {
            query.push(("method", m.to_string()));
        }
        query.push(("school", self.school.to_string()));
        let query: Vec<String> = query.iter().map(|(k, v)| format!("{}={}", url_encode(k), url_encode(v))).collect();
        format!("https://api.aladhan.com/v1/{path}/{day}?{}", query.join("&"))
    }
}

/// "0.######": at most 6 decimals, no trailing zeros.
fn num(v: f64) -> String {
    let s = format!("{v:.6}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Percent-encode everything except RFC 3986 unreserved characters.
fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// File-name safe: lowercase letters, digits and '-' stay, the rest becomes '_'.
fn sanitize(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c.to_ascii_lowercase() } else { '_' }).collect()
}

// ---------------------------------------------------------------- AlAdhan data

/// One day as AlAdhan returned it (no corrections). This is what the cache stores.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct RawDay {
    method: String,
    hijri: Option<RawHijri>,
    /// name -> "HH:MM", the six names in NAMES
    timings: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct RawHijri {
    day: u32,
    month_en: String,
    month_ar: String,
    year: u32,
}

/// "05:02", "5:02 (+04)", "2026-10-20T05:02:00" -> "05:02". None if no valid time is in there.
fn clean_time(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    for (i, _) in raw.match_indices(':') {
        // up to two digits before the colon, exactly two after
        let before = bytes[..i].iter().rev().take_while(|b| b.is_ascii_digit()).count().min(2);
        let after = bytes[i + 1..].iter().take(2).take_while(|b| b.is_ascii_digit()).count();
        if before == 0 || after != 2 {
            continue;
        }
        let h: u32 = raw[i - before..i].parse().ok()?;
        let m: u32 = raw[i + 1..i + 3].parse().ok()?;
        if h < 24 && m < 60 {
            return Some(format!("{h:02}:{m:02}"));
        }
    }
    None
}

/// Move an "HH:MM" by `delta` minutes, wrapping within the day.
fn shift(time: &str, delta: i64) -> String {
    let (h, m) = time.split_once(':').unwrap_or(("0", "0"));
    let total = h.parse::<i64>().unwrap_or(0) * 60 + m.parse::<i64>().unwrap_or(0) + delta;
    let total = total.rem_euclid(24 * 60);
    format!("{:02}:{:02}", total / 60, total % 60)
}

fn number(v: &Value) -> Option<u32> {
    v.as_u64().map(|n| n as u32).or_else(|| v.as_str()?.trim().parse().ok())
}

/// Pull the six times, the method name and the Hijri date out of an AlAdhan response body.
fn parse_response(body: &str) -> Result<RawDay, String> {
    let v: Value = serde_json::from_str(body).map_err(|e| format!("AlAdhan sent something unreadable: {e}"))?;
    if let Some(code) = v["code"].as_i64().filter(|c| *c != 200) {
        return Err(format!("AlAdhan error {code}: {}", v["data"].as_str().or(v["status"].as_str()).unwrap_or("unknown")));
    }
    let data = &v["data"];
    let timings = data["timings"].as_object().ok_or("AlAdhan response had no timings")?;
    let mut out = BTreeMap::new();
    for name in NAMES {
        let time = timings.get(name).and_then(Value::as_str).and_then(clean_time);
        out.insert(name.to_string(), time.ok_or_else(|| format!("AlAdhan response had no {name} time"))?);
    }
    let h = &data["date"]["hijri"];
    let hijri = (|| {
        Some(RawHijri {
            day: number(&h["day"])?,
            month_en: h["month"]["en"].as_str()?.to_string(),
            month_ar: h["month"]["ar"].as_str()?.to_string(),
            year: number(&h["year"])?,
        })
    })();
    Ok(RawDay {
        method: data["meta"]["method"]["name"].as_str().unwrap_or("").to_string(),
        hijri,
        timings: out,
    })
}

/// Raw day + corrections -> what the frontend gets. Corrections are clamped to +-60 like the old app.
fn build_day(raw: &RawDay, cfg: &Config, date: NaiveDate, from_cache: bool, stale: bool) -> PrayerDay {
    let times = NAMES
        .iter()
        .map(|name| {
            let delta = if *name == "Sunrise" { 0 } else { cfg.corrections.get(*name).copied().unwrap_or(0) };
            PrayerTime { name: name.to_string(), time: shift(&raw.timings[*name], delta.clamp(-60, 60)) }
        })
        .collect();
    PrayerDay {
        date: date.format("%Y-%m-%d").to_string(),
        location: cfg.label(),
        method: raw.method.clone(),
        // another day's Hijri date would be wrong, so a stale day carries none
        hijri: if stale {
            None
        } else {
            raw.hijri.as_ref().map(|h| Hijri {
                day: h.day,
                month_en: h.month_en.clone(),
                month_ar: h.month_ar.clone(),
                year: h.year,
            })
        },
        times,
        from_cache,
        stale,
    }
}

// ---------------------------------------------------------------- caches

fn cache_file(dir: &Path, cfg: &Config, date: NaiveDate) -> PathBuf {
    dir.join(format!("{}_{}.json", date.format("%Y%m%d"), cfg.key()))
}

fn read_cache(path: &Path) -> Option<RawDay> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

/// The newest cached day with the same location, method and school as `cfg`.
fn latest_cached(dir: &Path, cfg: &Config) -> Option<RawDay> {
    let suffix = format!("_{}.json", cfg.key());
    let mut best: Option<(String, PathBuf)> = None;
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(stamp) = name.strip_suffix(&suffix) else { continue };
        if stamp.len() == 8 && stamp.bytes().all(|b| b.is_ascii_digit()) && best.as_ref().map_or(true, |(s, _)| stamp > s.as_str()) {
            best = Some((stamp.to_string(), entry.path()));
        }
    }
    read_cache(&best?.1)
}

/// The old app's cache file for `date` (`20261020_City_...json`) when it was made for the same
/// place. Its times already include the old app's adjustments, so they are used as they are.
fn legacy_cache(dir: &Path, cfg: &Config, date: NaiveDate) -> Option<RawDay> {
    let prefix = format!("{}_", date.format("%Y%m%d"));
    let mut files: Vec<_> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        .collect();
    files.sort_by_key(|e| std::cmp::Reverse(e.metadata().and_then(|m| m.modified()).ok()));
    for entry in files {
        let Ok(text) = fs::read_to_string(entry.path()) else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
        if !v["Location"].as_str().is_some_and(|l| l.eq_ignore_ascii_case(&cfg.label())) {
            continue;
        }
        let mut timings = BTreeMap::new();
        for t in v["Times"].as_array().into_iter().flatten() {
            if let (Some(name), Some(time)) = (t["Name"].as_str(), t["Time"].as_str().and_then(clean_time)) {
                timings.insert(name.to_string(), time);
            }
        }
        if NAMES.iter().all(|n| timings.contains_key(*n)) {
            return Some(RawDay { method: v["MethodName"].as_str().unwrap_or("").to_string(), hijri: None, timings });
        }
    }
    None
}

// ---------------------------------------------------------------- fetching

fn http_get(url: &str) -> Result<String, String> {
    let tls = native_tls::TlsConnector::new().map_err(|e| format!("TLS setup failed: {e}"))?;
    let agent = ureq::AgentBuilder::new()
        .tls_connector(Arc::new(tls))
        .timeout(Duration::from_secs(15))
        .build();
    match agent.get(url).call() {
        Ok(resp) => resp.into_string().map_err(|e| format!("could not read AlAdhan's answer: {e}")),
        Err(ureq::Error::Status(code, _)) => Err(format!("AlAdhan answered HTTP {code}")),
        Err(e) => Err(format!("could not reach AlAdhan: {e}")),
    }
}

/// Cache -> AlAdhan -> old app's cache -> newest of our cached days -> error.
/// `fetch` is the HTTP GET (a parameter so the tests can fake it).
fn resolve(
    cache_dir: &Path,
    legacy_dir: Option<&Path>,
    cfg: &Config,
    date: NaiveDate,
    fetch: &dyn Fn(&str) -> Result<String, String>,
) -> Result<PrayerDay, String> {
    let file = cache_file(cache_dir, cfg, date);
    if let Some(raw) = read_cache(&file) {
        return Ok(build_day(&raw, cfg, date, true, false));
    }

    let fetched = fetch(&cfg.url(date)).and_then(|body| parse_response(&body));
    let err = match fetched {
        Ok(raw) => {
            // a failed cache write only costs a refetch next time
            if fs::create_dir_all(cache_dir).is_ok() {
                if let Ok(text) = serde_json::to_string_pretty(&raw) {
                    let _ = fs::write(&file, text);
                }
            }
            return Ok(build_day(&raw, cfg, date, false, false));
        }
        Err(e) => e,
    };

    if let Some(raw) = legacy_dir.and_then(|d| legacy_cache(d, cfg, date)) {
        // its times already have the old adjustments in them, so no corrections on top
        return Ok(build_day(&raw, &Config { corrections: BTreeMap::new(), ..cfg.clone() }, date, true, false));
    }
    if let Some(raw) = latest_cached(cache_dir, cfg) {
        return Ok(build_day(&raw, cfg, date, true, true));
    }
    Err(format!("No prayer times for {date}: {err}"))
}

#[tauri::command]
pub async fn get_prayer_day(app: AppHandle, date: String) -> Result<PrayerDay, String> {
    let day = NaiveDate::parse_from_str(&date, "%Y-%m-%d").map_err(|_| format!("bad date '{date}', expected YYYY-MM-DD"))?;
    let settings = crate::settings::read(&app)?;
    let cfg = Config::from_settings(&settings["prayer"]);
    let cache_dir = app.path().app_config_dir().map_err(|e| e.to_string())?.join("prayer-cache");
    let legacy_dir = std::env::var("APPDATA").ok().map(|a| PathBuf::from(a).join("WindowsPrayerTime").join("cache"));
    tauri::async_runtime::spawn_blocking(move || resolve(&cache_dir, legacy_dir.as_deref(), &cfg, day, &http_get))
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    // AlAdhan's answer for Dubai, 20-10-2026, city mode, auto method, school 0 (trimmed)
    const SAMPLE: &str = r#"{"code":200,"status":"OK","data":{"timings":{"Fajr":"05:02","Sunrise":"06:20","Dhuhr":"12:07","Asr":"15:22","Sunset":"17:50","Maghrib":"17:50","Isha":"19:05","Imsak":"04:52","Midnight":"00:03"},"date":{"readable":"20 Oct 2026","hijri":{"date":"09-05-1448","day":"9","weekday":{"en":"Al Thalaata","ar":"الثلاثاء"},"month":{"number":5,"en":"Jumādá al-ūlá","ar":"جُمادى الأولى","days":30},"year":"1448"},"gregorian":{"date":"20-10-2026","day":"20"}},"meta":{"timezone":"Asia/Dubai","method":{"id":16,"name":"Dubai (experimental)"}}}}"#;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    fn dubai() -> Config {
        Config::from_settings(&json!({ "locationMode": "city", "city": "Dubai", "country": "United Arab Emirates", "method": null, "school": 0 }))
    }

    /// A fresh empty directory under the system temp dir.
    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("income-ladder-prayer-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn times(day: &PrayerDay) -> Vec<String> {
        day.times.iter().map(|t| format!("{} {}", t.name, t.time)).collect()
    }

    #[test]
    fn parses_a_real_response() {
        let raw = parse_response(SAMPLE).unwrap();
        assert_eq!(raw.method, "Dubai (experimental)");
        assert_eq!(raw.timings["Fajr"], "05:02");
        assert_eq!(raw.timings["Isha"], "19:05");
        let h = raw.hijri.clone().unwrap();
        assert_eq!((h.day, h.year, h.month_en.as_str()), (9, 1448, "Jumādá al-ūlá"));
        assert_eq!(h.month_ar, "جُمادى الأولى");

        let day = build_day(&raw, &dubai(), d("2026-10-20"), false, false);
        assert_eq!(
            times(&day),
            ["Fajr 05:02", "Sunrise 06:20", "Dhuhr 12:07", "Asr 15:22", "Maghrib 17:50", "Isha 19:05"]
        );
        assert_eq!(day.location, "Dubai, United Arab Emirates");
        assert_eq!(day.date, "2026-10-20");
        assert!(!day.from_cache && !day.stale);
    }

    #[test]
    fn rejects_bad_responses() {
        assert!(parse_response("not json").is_err());
        assert!(parse_response(r#"{"code":400,"status":"BAD_REQUEST","data":"Unable to find city"}"#).unwrap_err().contains("400"));
        assert!(parse_response(r#"{"code":200,"data":{"timings":{"Fajr":"05:02"}}}"#).is_err());
    }

    #[test]
    fn strips_time_suffixes() {
        assert_eq!(clean_time("05:02"), Some("05:02".into()));
        assert_eq!(clean_time("05:02 (+04)"), Some("05:02".into()));
        assert_eq!(clean_time("5:02 (GST)"), Some("05:02".into()));
        assert_eq!(clean_time("2026-10-20T05:02:00"), Some("05:02".into()));
        assert_eq!(clean_time("24:10"), None);
        assert_eq!(clean_time("soon"), None);
    }

    #[test]
    fn corrections_shift_and_wrap() {
        assert_eq!(shift("05:02", 3), "05:05");
        assert_eq!(shift("05:02", -3), "04:59");
        assert_eq!(shift("23:50", 15), "00:05");
        assert_eq!(shift("00:10", -20), "23:50");

        let raw = parse_response(SAMPLE).unwrap();
        let cfg = Config::from_settings(&json!({ "corrections": { "Fajr": -5, "Maghrib": 3, "Isha": 500, "Sunrise": 9 } }));
        let day = build_day(&raw, &cfg, d("2026-10-20"), false, false);
        // Fajr -5, Sunrise untouched, Maghrib +3, Isha clamped to +60
        assert_eq!(
            times(&day),
            ["Fajr 04:57", "Sunrise 06:20", "Dhuhr 12:07", "Asr 15:22", "Maghrib 17:53", "Isha 20:05"]
        );
    }

    #[test]
    fn builds_the_same_urls_as_the_old_app() {
        assert_eq!(
            dubai().url(d("2026-10-20")),
            "https://api.aladhan.com/v1/timingsByCity/20-10-2026?city=Dubai&country=United%20Arab%20Emirates&school=0"
        );
        let coords = Config::from_settings(&json!({
            "locationMode": "coords", "latitude": 25.0734, "longitude": 55.2979, "method": 16, "school": 1
        }));
        assert_eq!(
            coords.url(d("2026-01-05")),
            "https://api.aladhan.com/v1/timings/05-01-2026?latitude=25.0734&longitude=55.2979&method=16&school=1"
        );
        assert_eq!(coords.label(), "25.07, 55.30");
        assert_eq!(url_encode("Zürich & Co"), "Z%C3%BCrich%20%26%20Co");
    }

    #[test]
    fn cache_key_is_stable_and_ignores_corrections() {
        let a = dubai();
        assert_eq!(a.key(), "city_dubai_united_arab_emirates_m-auto_s0");
        let with_corrections = Config::from_settings(&json!({ "corrections": { "Fajr": 4 } }));
        assert_eq!(a.key(), with_corrections.key());
        let hanafi = Config::from_settings(&json!({ "school": 1 }));
        assert_ne!(a.key(), hanafi.key());
        let method = Config::from_settings(&json!({ "method": 4 }));
        assert_ne!(a.key(), method.key());
        assert_eq!(
            cache_file(Path::new("c"), &a, d("2026-10-20")).file_name().unwrap().to_str().unwrap(),
            "20261020_city_dubai_united_arab_emirates_m-auto_s0.json"
        );
    }

    #[test]
    fn maps_the_real_old_settings_shape() {
        let text = r#"{
            "LocationMode": "City", "City": "Dubai", "Country": "United Arab Emirates", "State": "",
            "Latitude": 25.0734, "Longitude": 55.2979, "DetectedCity": "Dubai",
            "UseAutomaticCalculationMethod": true, "CalculationMethod": 16, "School": 0,
            "AdhanAlertsEnabled": true, "IqamahAlertsEnabled": true, "SoundEnabled": true,
            "WidgetTheme": "GoldDarkBlue",
            "IqamahOffsetsMinutes": { "Fajr": 25, "Dhuhr": 20, "Asr": 20, "Maghrib": 3, "Isha": 20 },
            "PrayerAdjustmentsMinutes": { "Fajr": 0, "Dhuhr": 0, "Asr": 0, "Maghrib": 0, "Isha": 0 },
            "LocationLabel": "Dubai, United Arab Emirates"
        }"#;
        let p = legacy_from_json(text).unwrap();
        assert_eq!(p["locationMode"], "city");
        assert_eq!(p["city"], "Dubai");
        assert_eq!(p["country"], "United Arab Emirates");
        assert_eq!(p["latitude"], 25.0734);
        assert_eq!(p["longitude"], 55.2979);
        assert!(p["method"].is_null() && p.as_object().unwrap().contains_key("method"));
        assert_eq!(p["school"], 0);
        assert_eq!(p["iqamahOffsets"]["Maghrib"], 3);
        assert_eq!(p["corrections"]["Isha"], 0);
        assert_eq!(p["iqamahAlerts"], true);
        // sound was on, so nothing says muted; unrelated keys never leak in
        assert!(p.get("muted").is_none() && p.get("WidgetTheme").is_none());
    }

    #[test]
    fn maps_auto_mode_fixed_method_and_muted() {
        let text = r#"{ "LocationMode": "Auto", "Latitude": 24.5, "Longitude": 54.4,
            "UseAutomaticCalculationMethod": false, "CalculationMethod": 4, "School": 1,
            "SoundEnabled": false, "IqamahAlertsEnabled": false }"#;
        let p = legacy_from_json(text).unwrap();
        assert_eq!(p["locationMode"], "coords");
        assert_eq!(p["latitude"], 24.5);
        assert_eq!(p["method"], 4);
        assert_eq!(p["school"], 1);
        assert_eq!(p["muted"], true);
        assert_eq!(p["iqamahAlerts"], false);
        // only keys that were found
        assert!(p.get("city").is_none() && p.get("corrections").is_none());

        let coords = legacy_from_json(r#"{ "LocationMode": "Coordinates" }"#).unwrap();
        assert_eq!(coords["locationMode"], "coords");
        assert!(legacy_from_json("not json").is_none());
    }

    #[test]
    fn cache_serves_forever_and_corrections_apply_without_refetch() {
        let dir = temp_dir("cache");
        let calls = Cell::new(0);
        let fetch = |_: &str| {
            calls.set(calls.get() + 1);
            Ok(SAMPLE.to_string())
        };
        let first = resolve(&dir, None, &dubai(), d("2026-10-20"), &fetch).unwrap();
        assert!(!first.from_cache);
        let second = resolve(&dir, None, &dubai(), d("2026-10-20"), &fetch).unwrap();
        assert!(second.from_cache && !second.stale);
        assert_eq!(times(&first), times(&second));
        assert!(second.hijri.is_some());

        let corrected = Config::from_settings(&json!({ "city": "Dubai", "country": "United Arab Emirates", "corrections": { "Fajr": 2 } }));
        let third = resolve(&dir, None, &corrected, d("2026-10-20"), &fetch).unwrap();
        assert!(third.from_cache);
        assert_eq!(third.times[0].time, "05:04");
        assert_eq!(calls.get(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn falls_back_to_the_old_app_cache_then_to_a_stale_day_then_errors() {
        let cache = temp_dir("fallback-cache");
        let legacy = temp_dir("fallback-legacy");
        let offline = |_: &str| Err::<String, String>("offline".into());

        // nothing anywhere
        let err = resolve(&cache, Some(&legacy), &dubai(), d("2026-10-21"), &offline).unwrap_err();
        assert!(err.contains("offline"));

        // one older day of ours
        resolve(&cache, None, &dubai(), d("2026-10-20"), &|_: &str| Ok(SAMPLE.to_string())).unwrap();
        let stale = resolve(&cache, Some(&legacy), &dubai(), d("2026-10-21"), &offline).unwrap();
        assert!(stale.stale && stale.from_cache && stale.hijri.is_none());
        assert_eq!(stale.date, "2026-10-21");
        assert_eq!(stale.times[0].time, "05:02");

        // the old app's cache for that very date wins over the stale day (its times include its adjustments)
        let old = r#"{"Date":"2026-10-21","Location":"Dubai, United Arab Emirates","TimeZone":"Asia/Dubai","MethodName":"Dubai (experimental)",
            "Times":[{"Name":"Fajr","Time":"2026-10-21T05:03:00"},{"Name":"Sunrise","Time":"2026-10-21T06:21:00"},
            {"Name":"Dhuhr","Time":"2026-10-21T12:07:00"},{"Name":"Asr","Time":"2026-10-21T15:21:00"},
            {"Name":"Maghrib","Time":"2026-10-21T17:49:00"},{"Name":"Isha","Time":"2026-10-21T19:04:00"}]}"#;
        fs::write(legacy.join("20261021_City_Dubai2C+United+Arab+Emirates_x.json"), old).unwrap();
        let cfg = Config::from_settings(&json!({ "corrections": { "Fajr": 10 } }));
        let day = resolve(&cache, Some(&legacy), &cfg, d("2026-10-21"), &offline).unwrap();
        assert!(day.from_cache && !day.stale);
        assert_eq!(times(&day)[0], "Fajr 05:03"); // no extra correction on top
        assert_eq!(day.times[5].time, "19:04");

        // a cache made for another place is not used
        let other = Config::from_settings(&json!({ "city": "Abu Dhabi" }));
        let err = resolve(&cache, Some(&legacy), &other, d("2026-10-21"), &offline);
        assert!(err.is_err());
        let _ = fs::remove_dir_all(&cache);
        let _ = fs::remove_dir_all(&legacy);
    }

    /// Hits the real API: cargo test prayer -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_dubai_today() {
        let dir = temp_dir("live");
        let cfg = dubai();
        let day = resolve(&dir, None, &cfg, d("2026-10-20"), &http_get).unwrap();
        println!("{} | {} | {}", day.location, day.method, day.date);
        for t in &day.times {
            println!("{:8} {}", t.name, t.time);
        }
        println!("hijri: {:?}", day.hijri);
        assert_eq!(
            times(&day),
            ["Fajr 05:02", "Sunrise 06:20", "Dhuhr 12:07", "Asr 15:22", "Maghrib 17:50", "Isha 19:05"]
        );
        assert!(!day.from_cache);
        let _ = fs::remove_dir_all(&dir);
    }
}
