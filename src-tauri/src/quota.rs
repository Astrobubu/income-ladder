//! Claude Code and Codex usage limits, read from the accounts already signed in on this PC.
//! Port of D:\Apps\QuotaNotch (C#). CONTRACT (the frontend depends on these shapes; keep them):
//!   get_quota() -> Vec<ProviderUsage>   (the Claude account in use, the other Claude accounts, then Codex)
//!
//! Claude: GET https://api.anthropic.com/api/oauth/usage with the token Claude Code keeps in
//! ~/.claude/.credentials.json. Codex: `codex app-server` over stdio JSON-RPC.
//! Other Claude accounts: `cswap list --json` (claude-swap), which looks after their logins itself.
//! Credentials are only read. Tokens are never refreshed, written, logged or returned.

use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Write},
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use chrono::{DateTime, NaiveDateTime, SecondsFormat, TimeZone, Utc};
use serde::Serialize;
use serde_json::{json, Value};
use tauri::{AppHandle, State};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CLAUDE_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const CODEX_TIMEOUT: Duration = Duration::from_secs(12);
const SWAP_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct UsageWindow {
    /// e.g. "5h" or "Weekly"
    pub label: String,
    /// 0..=100
    pub percent_remaining: f64,
    /// RFC 3339
    pub resets_at: Option<String>,
    pub window_minutes: Option<u64>,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ProviderUsage {
    /// "claude" | "codex", or "claude:<n>" (claude-swap account number) when there are several accounts
    pub id: String,
    /// "Claude" | "Codex"
    pub name: String,
    /// which account, when there are several
    pub account: Option<String>,
    /// the account Claude Code is signed in to (only set when there are several)
    pub in_use: bool,
    /// "fresh" | "stale" (last good values, latest fetch failed) | "unavailable" | "signedOut"
    pub state: String,
    pub session: Option<UsageWindow>,
    pub weekly: Option<UsageWindow>,
    /// RFC 3339 time of the last successful fetch
    pub updated_at: Option<String>,
    /// short human-readable reason when state isn't "fresh"
    pub detail: Option<String>,
}

/// Last good result per provider, so a temporary failure shows "stale" values instead of nothing.
#[derive(Default)]
pub struct QuotaCache(pub Mutex<HashMap<String, ProviderUsage>>);

/// Why a fetch failed. `signed_out` means the user has to log in again.
#[derive(Debug)]
struct FetchError {
    signed_out: bool,
    message: String,
}

impl FetchError {
    fn failed(message: &str) -> Self {
        Self { signed_out: false, message: message.into() }
    }
    fn signed_out(message: &str) -> Self {
        Self { signed_out: true, message: message.into() }
    }
}

/// The two windows a successful fetch produces.
struct Windows {
    session: Option<UsageWindow>,
    weekly: Option<UsageWindow>,
}

// One fetch per provider at a time: a manual refresh landing on a timer refresh waits instead of
// starting a second Codex process or hitting Claude twice.
static CLAUDE_GATE: Mutex<()> = Mutex::new(());
static CODEX_GATE: Mutex<()> = Mutex::new(());

#[tauri::command]
pub async fn get_quota(app: AppHandle, cache: State<'_, QuotaCache>) -> Result<Vec<ProviderUsage>, String> {
    let _ = app;
    let claude = tauri::async_runtime::spawn_blocking(|| {
        let _gate = CLAUDE_GATE.lock().unwrap_or_else(|e| e.into_inner());
        (fetch_claude(), swap_accounts())
    });
    let codex = tauri::async_runtime::spawn_blocking(|| {
        let _gate = CODEX_GATE.lock().unwrap_or_else(|e| e.into_inner());
        fetch_codex()
    });
    let (claude, accounts) = claude.await.map_err(|e| e.to_string())?;
    let codex = codex.await.map_err(|e| e.to_string())?;

    let mut cached = cache.0.lock().map_err(|_| "quota cache poisoned".to_string())?;
    let now = Utc::now();
    let mut out = Vec::with_capacity(3);
    let mut add = |id: &str, name: &str, account: Option<String>, in_use: bool, result| {
        let mut usage = resolve(id, name, result, cached.get(id), now);
        usage.account = account;
        usage.in_use = in_use;
        if usage.state == "fresh" {
            cached.insert(id.to_string(), usage.clone());
        }
        out.push(usage);
    };
    // the id names the account, so after a switch one account never shows the other's last known values
    let (live, others): (Vec<_>, Vec<_>) = accounts.into_iter().partition(|a| a.active);
    match live.into_iter().next() {
        Some(a) if !others.is_empty() => add(&a.id, "Claude", Some(a.label), true, claude),
        _ => add("claude", "Claude", None, false, claude),
    }
    for a in others {
        add(&a.id, "Claude", Some(a.label), false, a.usage);
    }
    add("codex", "Codex", None, false, codex);
    Ok(out)
}

/// Turn a fetch result into what the frontend sees, falling back to the last good value.
fn resolve(
    id: &str,
    name: &str,
    result: Result<Windows, FetchError>,
    last_good: Option<&ProviderUsage>,
    now: DateTime<Utc>,
) -> ProviderUsage {
    match result {
        Ok(w) => ProviderUsage {
            id: id.into(),
            name: name.into(),
            account: None,
            in_use: false,
            state: "fresh".into(),
            session: w.session,
            weekly: w.weekly,
            updated_at: Some(rfc3339(now)),
            detail: None,
        },
        Err(e) => match last_good {
            Some(prev) => ProviderUsage {
                state: "stale".into(),
                detail: Some(e.message),
                ..prev.clone()
            },
            None => ProviderUsage {
                id: id.into(),
                name: name.into(),
                account: None,
                in_use: false,
                state: if e.signed_out { "signedOut" } else { "unavailable" }.into(),
                session: None,
                weekly: None,
                updated_at: None,
                detail: Some(e.message),
            },
        },
    }
}

fn rfc3339(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// Used percent -> remaining percent, clamped to 0..=100.
fn remaining(used: f64) -> f64 {
    if used.is_finite() {
        (100.0 - used).clamp(0.0, 100.0)
    } else {
        0.0
    }
}

// ---------------------------------------------------------------------------------------------
// Claude
// ---------------------------------------------------------------------------------------------

fn credentials_path() -> PathBuf {
    let home = std::env::var("USERPROFILE").unwrap_or_default();
    PathBuf::from(home).join(".claude").join(".credentials.json")
}

/// Read the access token. Errors never include file contents.
fn read_claude_token() -> Result<String, FetchError> {
    let path = credentials_path();
    let bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(if path.parent().is_some_and(|p| p.exists()) {
                FetchError::signed_out("Run `claude login`")
            } else {
                FetchError::signed_out("Install Claude Code, then run `claude login`")
            });
        }
        Err(_) => return Err(FetchError::failed("Claude Code credentials are temporarily unavailable")),
    };
    let root: Value =
        serde_json::from_slice(&bytes).map_err(|_| FetchError::failed("Claude Code credentials could not be read"))?;
    parse_claude_token(&root, Utc::now().timestamp_millis())
}

fn parse_claude_token(root: &Value, now_ms: i64) -> Result<String, FetchError> {
    let oauth = &root["claudeAiOauth"];
    let token = oauth["accessToken"].as_str().map(str::trim).filter(|t| !t.is_empty());
    let expires_ms = oauth["expiresAt"].as_i64();
    let (Some(token), Some(expires_ms)) = (token, expires_ms) else {
        return Err(FetchError::signed_out("Run `claude login`"));
    };
    if expires_ms <= now_ms {
        // Claude Code refreshes this itself when it runs; we must not race it.
        return Err(FetchError::signed_out("Session expired, run `claude login`"));
    }
    Ok(token.to_string())
}

fn http_agent() -> Result<ureq::Agent, FetchError> {
    let tls = native_tls::TlsConnector::new().map_err(|_| FetchError::failed("TLS is unavailable"))?;
    Ok(ureq::AgentBuilder::new()
        .tls_connector(Arc::new(tls))
        .timeout(Duration::from_secs(15))
        .build())
}

fn fetch_claude() -> Result<Windows, FetchError> {
    let token = read_claude_token()?;
    let agent = http_agent()?;
    let response = agent
        .get(CLAUDE_USAGE_URL)
        .set("Authorization", &format!("Bearer {token}"))
        .set("anthropic-beta", "oauth-2025-04-20")
        .call();
    let body: Value = match response {
        Ok(r) => r
            .into_json()
            .map_err(|_| FetchError::failed("Claude provider response changed"))?,
        Err(ureq::Error::Status(401 | 403, _)) => return Err(FetchError::signed_out("Run `claude login`")),
        Err(ureq::Error::Status(429, _)) => return Err(FetchError::failed("Claude is delaying usage checks")),
        Err(_) => return Err(FetchError::failed("Claude usage is temporarily unavailable")),
    };
    parse_claude_usage(&body)
}

/// `five_hour` and `seven_day` each look like {"utilization": 37.0, "resets_at": "2026-..."}.
fn parse_claude_usage(root: &Value) -> Result<Windows, FetchError> {
    let session = claude_window(&root["five_hour"], "5h", 300);
    let weekly = claude_window(&root["seven_day"], "Weekly", 7 * 24 * 60);
    if session.is_none() && weekly.is_none() {
        return Err(FetchError::failed("Claude returned no usage windows"));
    }
    Ok(Windows { session, weekly })
}

fn claude_window(v: &Value, label: &str, minutes: u64) -> Option<UsageWindow> {
    let used = v.get("utilization")?.as_f64().filter(|u| u.is_finite())?;
    let resets_at = v["resets_at"].as_str().and_then(parse_reset_time).map(rfc3339);
    Some(UsageWindow {
        label: label.into(),
        percent_remaining: remaining(used),
        resets_at,
        window_minutes: Some(minutes),
    })
}

/// One account known to claude-swap.
struct SwapAccount {
    id: String,
    label: String,
    active: bool,
    usage: Result<Windows, FetchError>,
}

/// Every account in claude-swap; empty when it isn't installed or doesn't answer.
fn swap_accounts() -> Vec<SwapAccount> {
    let home = std::env::var("USERPROFILE").unwrap_or_default();
    let exe = PathBuf::from(home).join(".local").join("bin").join("cswap.exe");
    let Ok(mut child) = Command::new(exe)
        .args(["list", "--json"])
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
    else {
        return Vec::new();
    };
    let Some(stdout) = child.stdout.take() else { return Vec::new() };
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(serde_json::from_reader::<_, Value>(BufReader::new(stdout)));
    });
    let root = rx.recv_timeout(SWAP_TIMEOUT);
    if root.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
    match root {
        Ok(Ok(v)) => parse_swap_accounts(&v),
        _ => Vec::new(),
    }
}

fn parse_swap_accounts(root: &Value) -> Vec<SwapAccount> {
    let accounts = root["accounts"].as_array().map(Vec::as_slice).unwrap_or_default();
    accounts
        .iter()
        .filter_map(|a| {
            let number = a["number"].as_u64()?;
            let email = a["email"].as_str().unwrap_or_default();
            let label = match email.split('@').next() {
                Some(s) if !s.is_empty() => s.to_string(),
                _ => format!("Account {number}"),
            };
            let window = |key: &str, label: &str, minutes: u64| {
                let v = &a["usage"][key];
                claude_window(&json!({ "utilization": v["pct"], "resets_at": v["resetsAt"] }), label, minutes)
            };
            let session = window("fiveHour", "5h", 300);
            let weekly = window("sevenDay", "Weekly", 7 * 24 * 60);
            let usage = if a["usageStatus"] == "relogin_required" {
                Err(FetchError::signed_out("Log in to this account, then run `cswap add`"))
            } else if session.is_none() && weekly.is_none() {
                Err(FetchError::failed("Claude usage is temporarily unavailable"))
            } else {
                Ok(Windows { session, weekly })
            };
            Some(SwapAccount { id: format!("claude:{number}"), label, active: a["active"] == true, usage })
        })
        .collect()
}

/// RFC 3339 normally; a timestamp without an offset is taken as UTC (QuotaNotch does the same).
fn parse_reset_time(s: &str) -> Option<DateTime<Utc>> {
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        return Some(t.with_timezone(&Utc));
    }
    NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f")
        .ok()
        .map(|n| Utc.from_utc_datetime(&n))
}

// ---------------------------------------------------------------------------------------------
// Codex
// ---------------------------------------------------------------------------------------------

/// Kills the whole process tree (cmd.exe -> node -> codex) and reaps it, whatever path we leave by.
struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        // child.kill() alone would only stop cmd.exe and leak the node processes under it
        let _ = Command::new("taskkill")
            .args(["/PID", &self.0.id().to_string(), "/T", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn codex_launcher() -> String {
    // npm installs a codex.cmd shim; fall back to whatever `codex` is on PATH
    std::env::var("APPDATA")
        .map(|a| PathBuf::from(a).join("npm").join("codex.cmd"))
        .ok()
        .filter(|p| p.exists())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "codex".into())
}

fn fetch_codex() -> Result<Windows, FetchError> {
    let shell = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into());
    let mut child = Command::new(shell)
        // raw_arg: cmd.exe has its own quoting rules, so Rust must not re-escape the quotes
        .raw_arg(format!("/d /s /c \"\"{}\" app-server --listen stdio://\"", codex_launcher()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|_| FetchError::failed("Codex CLI is unavailable"))?;
    let mut stdin = child.stdin.take().ok_or_else(|| FetchError::failed("Codex CLI is unavailable"))?;
    let stdout = child.stdout.take().ok_or_else(|| FetchError::failed("Codex CLI is unavailable"))?;
    let _guard = ChildGuard(child);

    // Reading a pipe can't time out, so a thread forwards lines and we wait on the channel.
    let (tx, rx) = mpsc::channel::<String>();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let deadline = Instant::now() + CODEX_TIMEOUT;
    let mut send = |msg: Value| -> Result<(), FetchError> {
        writeln!(stdin, "{msg}")
            .and_then(|_| stdin.flush())
            .map_err(|_| FetchError::failed("Codex CLI is unavailable"))
    };

    send(json!({
        "method": "initialize", "id": 1,
        "params": { "clientInfo": { "name": "income_ladder", "title": "Income Ladder", "version": "1.0.0" },
                    "capabilities": {} }
    }))?;
    read_codex_response(&rx, 1, deadline)?;

    send(json!({ "method": "initialized", "params": {} }))?;
    send(json!({ "method": "account/read", "id": 2, "params": { "refreshToken": false } }))?;
    let account = read_codex_response(&rx, 2, deadline)?;
    if account.get("account").is_some_and(Value::is_null) {
        return Err(FetchError::signed_out("Run `codex login`"));
    }

    send(json!({ "method": "account/rateLimits/read", "id": 3 }))?;
    let limits = read_codex_response(&rx, 3, deadline)?;
    parse_codex_limits(&limits)
}

/// Wait for the JSON-RPC response with this id; lines that aren't JSON or have other ids are skipped.
fn read_codex_response(rx: &mpsc::Receiver<String>, id: i64, deadline: Instant) -> Result<Value, FetchError> {
    loop {
        let wait = deadline.saturating_duration_since(Instant::now());
        let line = match rx.recv_timeout(wait) {
            Ok(l) => l,
            Err(mpsc::RecvTimeoutError::Timeout) => return Err(FetchError::failed("Codex usage check timed out")),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(FetchError::failed(if id == 1 {
                    "Codex CLI is unavailable"
                } else {
                    "Codex account limits are unavailable"
                }))
            }
        };
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        if msg["id"].as_i64() != Some(id) {
            continue;
        }
        if msg.get("error").is_some() {
            return Err(FetchError::failed("Codex account limits are unavailable"));
        }
        if let Some(result) = msg.get("result") {
            return Ok(result.clone());
        }
    }
}

/// `rateLimits.primary` / `.secondary`: {"usedPercent", "windowDurationMins", "resetsAt" (unix seconds)}.
fn parse_codex_limits(result: &Value) -> Result<Windows, FetchError> {
    let limits = &result["rateLimits"];
    let primary = codex_window(&limits["primary"]);
    let secondary = codex_window(&limits["secondary"]);
    let session = pick_codex_window(&primary, &secondary, false);
    let weekly = pick_codex_window(&primary, &secondary, true);
    if session.is_none() && weekly.is_none() {
        return Err(FetchError::failed("Codex returned no usage windows"));
    }
    Ok(Windows { session, weekly })
}

fn codex_window(v: &Value) -> Option<UsageWindow> {
    let used = v.get("usedPercent")?.as_f64().filter(|u| u.is_finite())?;
    let window_minutes = v["windowDurationMins"]
        .as_f64()
        .filter(|m| *m >= 0.0)
        .map(|m| m.round() as u64);
    let resets_at = v["resetsAt"]
        .as_i64()
        .and_then(|s| Utc.timestamp_opt(s, 0).single())
        .map(rfc3339);
    Some(UsageWindow {
        label: String::new(),
        percent_remaining: remaining(used),
        resets_at,
        window_minutes,
    })
}

/// Same rule as QuotaNotch: a window of 24h or more is the weekly one, shorter is the session.
/// A window with no duration counts as a session, except the secondary one when it's all we have for weekly.
fn pick_codex_window(
    primary: &Option<UsageWindow>,
    secondary: &Option<UsageWindow>,
    weekly: bool,
) -> Option<UsageWindow> {
    let is_weekly = |w: &UsageWindow| w.window_minutes.is_some_and(|m| m >= 24 * 60);
    let label = if weekly { "Weekly" } else { "5h" };
    let relabel = |w: &UsageWindow| UsageWindow { label: label.into(), ..w.clone() };

    if let Some(w) = [primary, secondary].into_iter().flatten().find(|w| is_weekly(w) == weekly) {
        return Some(relabel(w));
    }
    let unknown = if weekly { secondary } else { primary };
    unknown.as_ref().filter(|w| w.window_minutes.is_none()).map(relabel)
}

// ---------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn fresh_usage() -> ProviderUsage {
        let w = Windows {
            session: Some(UsageWindow {
                label: "5h".into(),
                percent_remaining: 60.0,
                resets_at: None,
                window_minutes: Some(300),
            }),
            weekly: None,
        };
        resolve("claude", "Claude", Ok(w), None, at("2026-10-20T10:00:00Z"))
    }

    #[test]
    fn claude_response_maps_both_windows() {
        let body = json!({
            "five_hour": { "utilization": 37.5, "resets_at": "2026-10-20T15:00:00.123456+00:00" },
            "seven_day": { "utilization": 80.0, "resets_at": "2026-10-24T09:00:00+04:00" },
            "seven_day_opus": { "utilization": 5.0, "resets_at": null }
        });
        let w = parse_claude_usage(&body).unwrap();
        let s = w.session.unwrap();
        assert_eq!(s.label, "5h");
        assert_eq!(s.percent_remaining, 62.5);
        assert_eq!(s.window_minutes, Some(300));
        assert_eq!(s.resets_at.as_deref(), Some("2026-10-20T15:00:00Z"));
        let wk = w.weekly.unwrap();
        assert_eq!(wk.label, "Weekly");
        assert_eq!(wk.percent_remaining, 20.0);
        assert_eq!(wk.window_minutes, Some(10080));
        // offset is converted to UTC
        assert_eq!(wk.resets_at.as_deref(), Some("2026-10-24T05:00:00Z"));
    }

    #[test]
    fn claude_missing_or_null_windows() {
        let body = json!({ "five_hour": { "utilization": 10.0, "resets_at": null }, "seven_day": null });
        let w = parse_claude_usage(&body).unwrap();
        assert_eq!(w.session.as_ref().unwrap().percent_remaining, 90.0);
        assert!(w.session.unwrap().resets_at.is_none());
        assert!(w.weekly.is_none());

        assert!(parse_claude_usage(&json!({ "five_hour": { "utilization": "x" } })).is_err());
        assert!(parse_claude_usage(&json!({})).is_err());
    }

    #[test]
    fn reset_time_without_offset_is_utc() {
        assert_eq!(parse_reset_time("2026-10-20T15:00:00").map(rfc3339).as_deref(), Some("2026-10-20T15:00:00Z"));
        assert!(parse_reset_time("soon").is_none());
    }

    #[test]
    fn used_converts_to_remaining_and_clamps() {
        assert_eq!(remaining(0.0), 100.0);
        assert_eq!(remaining(25.0), 75.0);
        assert_eq!(remaining(100.0), 0.0);
        assert_eq!(remaining(130.0), 0.0);
        assert_eq!(remaining(-5.0), 100.0);
        assert_eq!(remaining(f64::NAN), 0.0);
    }

    #[test]
    fn claude_token_checks() {
        let ok = json!({ "claudeAiOauth": { "accessToken": "fake-token", "expiresAt": 2_000_000 } });
        assert_eq!(parse_claude_token(&ok, 1_000_000).unwrap(), "fake-token");

        let expired = parse_claude_token(&ok, 2_000_000).unwrap_err();
        assert!(expired.signed_out);

        let missing = parse_claude_token(&json!({ "claudeAiOauth": { "accessToken": " " } }), 0).unwrap_err();
        assert!(missing.signed_out);
        assert!(parse_claude_token(&json!({}), 0).unwrap_err().signed_out);
    }

    #[test]
    fn codex_response_maps_session_and_weekly() {
        let result = json!({ "rateLimits": {
            "primary":   { "usedPercent": 12, "windowDurationMins": 300,   "resetsAt": 1_760_972_400 },
            "secondary": { "usedPercent": 45.5, "windowDurationMins": 10080, "resetsAt": 1_761_400_000 }
        }});
        let w = parse_codex_limits(&result).unwrap();
        let s = w.session.unwrap();
        assert_eq!(s.label, "5h");
        assert_eq!(s.percent_remaining, 88.0);
        assert_eq!(s.window_minutes, Some(300));
        assert_eq!(s.resets_at.as_deref(), Some("2025-10-20T15:00:00Z"));
        let wk = w.weekly.unwrap();
        assert_eq!(wk.label, "Weekly");
        assert_eq!(wk.percent_remaining, 54.5);
        assert_eq!(wk.window_minutes, Some(10080));
    }

    #[test]
    fn codex_windows_are_picked_by_duration_not_position() {
        // only a weekly window, reported as primary
        let result = json!({ "rateLimits": { "primary": { "usedPercent": 10, "windowDurationMins": 10080 } } });
        let w = parse_codex_limits(&result).unwrap();
        assert!(w.session.is_none());
        assert_eq!(w.weekly.unwrap().percent_remaining, 90.0);

        // durations unknown: primary is the session, secondary the weekly
        let result = json!({ "rateLimits": {
            "primary": { "usedPercent": 10 }, "secondary": { "usedPercent": 20 } } });
        let w = parse_codex_limits(&result).unwrap();
        assert_eq!(w.session.unwrap().percent_remaining, 90.0);
        assert_eq!(w.weekly.unwrap().percent_remaining, 80.0);

        assert!(parse_codex_limits(&json!({ "rateLimits": null })).is_err());
        assert!(parse_codex_limits(&json!({})).is_err());
    }

    #[test]
    fn codex_protocol_skips_noise_and_other_ids() {
        let (tx, rx) = mpsc::channel();
        for line in [
            "starting up...",
            r#"{"method":"something/notification","params":{}}"#,
            r#"{"id":1,"result":{"ignored":true}}"#,
            r#"{"id":2,"result":{"account":{"planType":"plus"}}}"#,
        ] {
            tx.send(line.to_string()).unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(1);
        let r = read_codex_response(&rx, 2, deadline).unwrap();
        assert_eq!(r["account"]["planType"], "plus");

        tx.send(r#"{"id":3,"error":{"code":-1,"message":"nope"}}"#.to_string()).unwrap();
        assert!(read_codex_response(&rx, 3, deadline).is_err());
    }

    #[test]
    fn swap_accounts_are_parsed() {
        let list = parse_swap_accounts(&json!({ "accounts": [
            { "number": 1, "email": "one@example.com", "active": true, "usageStatus": "relogin_required", "usage": null },
            { "number": 2, "email": "two@example.com", "active": false, "usageStatus": "ok", "usage": {
                "fiveHour": { "pct": 0.0 },
                "sevenDay": { "pct": 30.0, "resetsAt": "2026-12-31T17:00:00+00:00" } } }
        ] }));
        assert_eq!(list.len(), 2);
        assert!(list[0].active && list[0].usage.as_ref().is_err_and(|e| e.signed_out));
        assert_eq!((list[1].id.as_str(), list[1].label.as_str(), list[1].active), ("claude:2", "two", false));
        let w = list[1].usage.as_ref().unwrap();
        assert_eq!(w.session.as_ref().unwrap().percent_remaining, 100.0);
        assert_eq!(w.weekly.as_ref().unwrap().percent_remaining, 70.0);
        assert_eq!(w.weekly.as_ref().unwrap().resets_at.as_deref(), Some("2026-12-31T17:00:00Z"));
        assert!(parse_swap_accounts(&json!({})).is_empty());
    }

    /// Asks the real claude-swap. Run with: cargo test swap -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_swap_accounts() {
        for a in swap_accounts() {
            println!("{} active={} ok={}", a.id, a.active, a.usage.is_ok());
        }
    }

    #[test]
    fn success_is_fresh_with_timestamp() {
        let u = fresh_usage();
        assert_eq!(u.state, "fresh");
        assert_eq!(u.updated_at.as_deref(), Some("2026-10-20T10:00:00Z"));
        assert!(u.detail.is_none());
    }

    #[test]
    fn failure_falls_back_to_last_good_as_stale() {
        let prev = fresh_usage();
        let u = resolve(
            "claude",
            "Claude",
            Err(FetchError::failed("Claude is delaying usage checks")),
            Some(&prev),
            at("2026-10-20T10:05:00Z"),
        );
        assert_eq!(u.state, "stale");
        assert_eq!(u.detail.as_deref(), Some("Claude is delaying usage checks"));
        assert_eq!(u.session.unwrap().percent_remaining, 60.0);
        // updated_at still points at the last successful fetch
        assert_eq!(u.updated_at.as_deref(), Some("2026-10-20T10:00:00Z"));

        // a signed-out failure with cached data is stale too, carrying the login hint
        let u = resolve(
            "claude",
            "Claude",
            Err(FetchError::signed_out("Run `claude login`")),
            Some(&prev),
            at("2026-10-20T10:05:00Z"),
        );
        assert_eq!(u.state, "stale");
        assert_eq!(u.detail.as_deref(), Some("Run `claude login`"));
    }

    #[test]
    fn failure_without_cache_is_unavailable_or_signed_out() {
        let now = at("2026-10-20T10:05:00Z");
        let u = resolve("codex", "Codex", Err(FetchError::failed("Codex usage check timed out")), None, now);
        assert_eq!(u.state, "unavailable");
        assert!(u.session.is_none() && u.weekly.is_none() && u.updated_at.is_none());
        assert_eq!(u.detail.as_deref(), Some("Codex usage check timed out"));

        let u = resolve("codex", "Codex", Err(FetchError::signed_out("Run `codex login`")), None, now);
        assert_eq!(u.state, "signedOut");
        assert_eq!(u.name, "Codex");
    }

    /// Hits the real accounts on this PC. Run with: cargo test quota -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_fetch_both_providers() {
        let now = Utc::now();
        let handles = [
            ("claude", "Claude", thread::spawn(fetch_claude)),
            ("codex", "Codex", thread::spawn(fetch_codex)),
        ];
        for (id, name, handle) in handles {
            let usage = resolve(id, name, handle.join().unwrap(), None, now);
            println!("{usage:#?}");
        }
    }
}
