//! Smart-home controls for the Home card: the Tuya kettle, over the LAN only.
//! The device lives in %APPDATA%\com.ahmad.incomeladder\home.json (copied from the Mac mini's Tuya
//! pull; the kettle's local key is a secret, so that file is never sent anywhere).
//!
//! Tuya local protocol 3.3 on TCP 6668. Frames are 55AA ... AA55 with a CRC32; the JSON inside is
//! AES-128-ECB with the device's local key. Status = DP_QUERY (0x0a), commands = CONTROL (0x07,
//! with a "3.3" + 12 zero bytes header). The datapoint map came from the cloud.

use std::{
    fs,
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use aes::cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit};
use serde::Serialize;
use serde_json::{json, Map, Value};
use tauri::{AppHandle, Manager};

/// One conversation with the kettle at a time: Tuya devices only like one socket.
static KETTLE_LOCK: Mutex<()> = Mutex::new(());

fn path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    Ok(dir.join("home.json"))
}

fn read(app: &AppHandle) -> Result<Value, String> {
    let p = path(app)?;
    let text = fs::read_to_string(&p).map_err(|_| "no home.json yet".to_string())?;
    serde_json::from_str(&text).map_err(|e| format!("home.json is not valid JSON: {e}"))
}

// ---------- Tuya 3.3 ----------

const DP_QUERY: u32 = 0x0a;
const CONTROL: u32 = 0x07;
const HEADER_33: &[u8] = b"3.3\0\0\0\0\0\0\0\0\0\0\0\0";

#[derive(Clone)]
struct Tuya {
    id: String,
    addr: SocketAddr,
    key: [u8; 16],
}

impl Tuya {
    fn from(dev: &Value) -> Result<Self, String> {
        let s = |k: &str| dev.get(k).and_then(Value::as_str).map(String::from).ok_or(format!("kettle has no {k} in home.json"));
        let version = s("version")?;
        if version != "3.3" {
            return Err(format!("kettle speaks Tuya {version}; only 3.3 is supported"));
        }
        let key: [u8; 16] = s("key")?.as_bytes().try_into().map_err(|_| "kettle key must be 16 characters".to_string())?;
        let ip: Ipv4Addr = s("ip")?.parse().map_err(|_| "kettle ip is not an IPv4 address".to_string())?;
        Ok(Tuya { id: s("id")?, addr: SocketAddr::from((ip, 6668)), key })
    }

    fn encrypt(&self, plain: &[u8]) -> Vec<u8> {
        let cipher = aes::Aes128::new(GenericArray::from_slice(&self.key));
        let pad = 16 - plain.len() % 16;
        let mut buf = plain.to_vec();
        buf.extend(std::iter::repeat(pad as u8).take(pad));
        for block in buf.chunks_mut(16) {
            cipher.encrypt_block(GenericArray::from_mut_slice(block));
        }
        buf
    }

    fn decrypt(&self, data: &[u8]) -> Option<Vec<u8>> {
        if data.is_empty() || data.len() % 16 != 0 {
            return None;
        }
        let cipher = aes::Aes128::new(GenericArray::from_slice(&self.key));
        let mut buf = data.to_vec();
        for block in buf.chunks_mut(16) {
            cipher.decrypt_block(GenericArray::from_mut_slice(block));
        }
        let pad = *buf.last()? as usize;
        if pad == 0 || pad > 16 || pad > buf.len() {
            return None;
        }
        buf.truncate(buf.len() - pad);
        Some(buf)
    }

    fn payload(&self, dps: Option<&Map<String, Value>>) -> Vec<u8> {
        let t = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0).to_string();
        let body = match dps {
            None => json!({ "gwId": self.id, "devId": self.id, "uid": self.id, "t": t }),
            Some(d) => json!({ "devId": self.id, "uid": self.id, "t": t, "dps": d }),
        };
        let enc = self.encrypt(body.to_string().as_bytes());
        if dps.is_some() {
            [HEADER_33, &enc].concat()
        } else {
            enc
        }
    }

    /// Send one command and return the dps from the first reply that carries any.
    fn call(&self, cmd: u32, dps: Option<&Map<String, Value>>) -> Result<Map<String, Value>, String> {
        let mut sock = TcpStream::connect_timeout(&self.addr, Duration::from_secs(3)).map_err(|e| format!("kettle unreachable: {e}"))?;
        sock.set_read_timeout(Some(Duration::from_millis(1500))).ok();
        sock.write_all(&frame(1, cmd, &self.payload(dps))).map_err(|e| e.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let Some(data) = read_frame(&mut sock)? else { break };
            // pushed status frames start with "3.3" + 12 bytes that aren't always zeros
            let data = if data.starts_with(b"3.3") && data.len() > HEADER_33.len() { &data[HEADER_33.len()..] } else { &data[..] };
            let Some(plain) = self.decrypt(data) else { continue }; // empty ack
            let msg: Value = serde_json::from_slice(&plain).map_err(|_| "kettle sent something that isn't JSON".to_string())?;
            if let Some(d) = msg.get("dps").and_then(Value::as_object) {
                return Ok(d.clone());
            }
        }
        // a CONTROL is often answered with an empty ack only; the caller re-reads the status
        if cmd == CONTROL {
            Ok(Map::new())
        } else {
            Err("kettle didn't answer".into())
        }
    }
}

fn frame(seq: u32, cmd: u32, payload: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(payload.len() + 24);
    m.extend(0x0000_55AAu32.to_be_bytes());
    m.extend(seq.to_be_bytes());
    m.extend(cmd.to_be_bytes());
    m.extend(((payload.len() + 8) as u32).to_be_bytes());
    m.extend(payload);
    let crc = crc32fast::hash(&m);
    m.extend(crc.to_be_bytes());
    m.extend(0x0000_AA55u32.to_be_bytes());
    m
}

/// One 55AA frame from the device: its data after the 4-byte return code. None when the socket
/// goes quiet.
fn read_frame(sock: &mut TcpStream) -> Result<Option<Vec<u8>>, String> {
    let mut head = [0u8; 16];
    match sock.read_exact(&mut head) {
        Ok(()) => {}
        Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::UnexpectedEof) => return Ok(None),
        Err(e) => return Err(e.to_string()),
    }
    if head[0..4] != 0x0000_55AAu32.to_be_bytes() {
        return Err("kettle sent a frame without the 55AA prefix".into());
    }
    let len = u32::from_be_bytes(head[12..16].try_into().unwrap()) as usize;
    if !(8..=4096).contains(&len) {
        return Err("kettle sent a frame with a strange length".into());
    }
    let mut rest = vec![0u8; len];
    sock.read_exact(&mut rest).map_err(|e| e.to_string())?;
    // [return code 4][data][crc 4][suffix 4]
    let data = if len >= 12 { rest[4..len - 8].to_vec() } else { Vec::new() };
    Ok(Some(data))
}

// ---------- kettle ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Kettle {
    on: bool,
    temp: Option<i64>,
    target: Option<i64>,
    status: Option<String>,
    min: i64,
    max: i64,
    /// the gentle-heating run, while it's going and for a while after
    gentle: Option<Gentle>,
}

fn kettle_dev(app: &AppHandle) -> Result<(Value, Tuya), String> {
    let doc = read(app)?;
    let dev = doc.get("kettle").cloned().ok_or("no kettle in home.json")?;
    let tuya = Tuya::from(&dev)?;
    Ok((dev, tuya))
}

// ---------- finding the kettle again when the router hands it a new IP ----------
//
// 2026-11-08 the kettle moved .47 → .48 (DHCP) and the card just said "Can't reach the kettle".
// When the saved IP stops answering, scan the same /24 for TCP 6668 and ask each open host for a
// status with the kettle's key: only the real kettle answers with readable dps. A hit is saved
// back to home.json. TCP rather than listening for Tuya's UDP broadcasts, which would need a
// firewall prompt. At most one scan a minute, so an unplugged kettle doesn't cost a scan per poll.

static LAST_SCAN: Mutex<Option<Instant>> = Mutex::new(None);
const SCAN_EVERY: Duration = Duration::from_secs(60);

fn unreachable(e: &str) -> bool {
    e.starts_with("kettle unreachable") || e == "kettle didn't answer"
}

fn locate(tuya: &Tuya) -> Option<Ipv4Addr> {
    let std::net::IpAddr::V4(old) = tuya.addr.ip() else { return None };
    let [a, b, c, _] = old.octets();
    let open: Vec<Ipv4Addr> = (1..=254u8)
        .map(|d| Ipv4Addr::new(a, b, c, d))
        .filter(|ip| *ip != old)
        .map(|ip| {
            std::thread::spawn(move || {
                TcpStream::connect_timeout(&SocketAddr::from((ip, 6668)), Duration::from_millis(600)).ok().map(|_| ip)
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .filter_map(|h| h.join().ok().flatten())
        .collect();
    open.into_iter().find(|ip| {
        let probe = Tuya { addr: SocketAddr::from((*ip, 6668)), ..tuya.clone() };
        probe.call(DP_QUERY, None).is_ok_and(|dps| !dps.is_empty())
    })
}

/// Run `f` against the kettle; if its saved IP doesn't answer, find it on the LAN, save the new
/// IP and run `f` once more.
fn with_kettle<T>(app: &AppHandle, f: impl Fn(&Value, &Tuya) -> Result<T, String>) -> Result<T, String> {
    let (dev, tuya) = kettle_dev(app)?;
    let err = match f(&dev, &tuya) {
        Err(e) if unreachable(&e) => e,
        other => return other,
    };
    {
        let mut last = LAST_SCAN.lock().map_err(|_| "scan lock poisoned")?;
        if last.is_some_and(|t| t.elapsed() < SCAN_EVERY) {
            return Err(err);
        }
        *last = Some(Instant::now());
    }
    let Some(ip) = locate(&tuya) else { return Err(err) };
    let mut doc = read(app)?;
    doc["kettle"]["ip"] = json!(ip.to_string());
    let text = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
    fs::write(path(app)?, text).map_err(|e| format!("found the kettle at {ip} but couldn't save home.json: {e}"))?;
    let (dev, tuya) = kettle_dev(app)?;
    f(&dev, &tuya)
}

fn range(dev: &Value) -> (i64, i64) {
    (dev.get("min").and_then(Value::as_i64).unwrap_or(40), dev.get("max").and_then(Value::as_i64).unwrap_or(100))
}

// ---------- gentle heating: short timed pulses instead of one long heat ----------
//
// This kettle's thermometer barely moves while it heats and only catches up after the heater
// stops (about a 15 s delay). 2026-10-26, a little water at 52°: 20 s of heat, reading ~60 at
// switch-off, then 66, 73, 77, 81, 84 ... 96 over the next minute, and the water boiled. Its own
// cut-off at "80" and a first version that switched off early by watching the reading both
// overshot by ~16°. So below BOIL_FROM the dashboard heats in timed pulses and only trusts
// settled readings:
//   1. a 1.5–4 s probe, then wait for the reading to settle (its peak is the water)
//   2. from that, seconds of heat per °C for this fill (a little water ~2°C/s, a full kettle
//      ~0.3°C/s; the plate keeps heating for a while after it's off, which this includes)
//   3. pulses sized to ~70% of the remaining gap, settling after each, until within CLOSE_ENOUGH
// The kettle's own setpoint stays at the target, so if the PC loses it mid-heat it still stops.
// Tested against a simulation of exactly that behaviour (tests::gentle_*).

pub const BOIL_FROM: i64 = 96;
const CLOSE_ENOUGH: f64 = 2.0;
const MAX_PULSES: u32 = 8;
/// how long "Ready" stays on the card after a run
const SHOW_DONE_FOR: Duration = Duration::from_secs(15 * 60);

trait Heater {
    /// (heating, reading in °C)
    fn read(&mut self) -> Result<(bool, f64), String>;
    fn switch(&mut self, on: bool) -> Result<(), String>;
    /// Wait; false when the run was cancelled.
    fn nap(&mut self, secs: f64) -> bool;
    fn report(&mut self, phase: &str, note: String);
}

/// The first pulse: short enough that even a little water can't run away.
fn probe_secs(gap: f64) -> f64 {
    (gap * 0.12).clamp(1.5, 4.0)
}

/// A pulse a bit shorter than the gap needs, so it creeps up rather than overshooting.
fn pulse_secs(gap: f64, spd: f64) -> f64 {
    (gap * spd * 0.7).clamp(1.5, 60.0)
}

/// Wait for the reading to stop climbing and return its peak (the water temperature).
/// None when cancelled.
fn settle(h: &mut dyn Heater, from: f64) -> Result<Option<f64>, String> {
    let mut peak = from;
    let (mut still, mut waited) = (0.0, 0.0);
    while waited < 150.0 {
        if !h.nap(3.0) {
            return Ok(None);
        }
        waited += 3.0;
        let (_, t) = h.read()?;
        if t > peak {
            peak = t;
            still = 0.0;
        } else {
            still += 3.0;
        }
        h.report("settling", format!("Letting it settle · {t:.0}°"));
        if waited >= 12.0 && still >= 21.0 {
            break;
        }
    }
    Ok(Some(peak))
}

/// Heat for `secs`. Stops early if even the lagging reading gets near the target. Ok(false) when
/// cancelled: the heater is then left alone, whoever cancelled owns it (a Boil may have just
/// switched it on).
fn pulse(h: &mut dyn Heater, secs: f64, target: f64) -> Result<bool, String> {
    h.switch(true)?;
    let mut left = secs;
    let mut first = true;
    while left > 0.0 {
        let step = left.min(2.0);
        if !h.nap(step) {
            return Ok(false);
        }
        left -= step;
        let (on, t) = h.read()?;
        if first && !on {
            return Err("The kettle didn't start heating. Is it on its base, with water in it?".into());
        }
        first = false;
        if !on || t >= target - 1.0 {
            break;
        }
    }
    h.switch(false)?;
    Ok(true)
}

/// The whole run. Ok(Some(water temperature)) when done, Ok(None) when cancelled.
/// `settle_first`: this run replaces one that may have just heated (the target was changed
/// mid-run), so that heat is still on its way into the reading. Measuring from there made the
/// next pulse look far too effective (2026-10-27: 1 s pulses that went nowhere).
fn gentle(h: &mut dyn Heater, target: f64, settle_first: bool) -> Result<Option<f64>, String> {
    let (heating, mut water) = h.read()?;
    if heating || settle_first {
        // already on (the phone app, or a run we're replacing): stop and get a true reading first
        if heating {
            h.switch(false)?;
        }
        let Some(t) = settle(h, water)? else { return Ok(None) };
        water = t;
    }
    let mut spd: Option<f64> = None; // seconds of heat per °C, for the water in it now
    let mut probe = probe_secs(target - water);
    for _ in 0..MAX_PULSES {
        let gap = target - water;
        if gap <= CLOSE_ENOUGH {
            break;
        }
        let secs = spd.map_or(probe, |s| pulse_secs(gap, s));
        h.report(
            "heating",
            match spd {
                None => format!("Testing how fast it heats · {water:.0}°"),
                Some(_) => format!("Heating {secs:.0} s · {water:.0}° → {target:.0}°"),
            },
        );
        if !pulse(h, secs, target)? {
            return Ok(None);
        }
        let Some(peak) = settle(h, water)? else { return Ok(None) };
        let rise = peak - water;
        if rise > 0.5 {
            let seen = secs / rise;
            spd = Some(spd.map_or(seen, |s| 0.5 * s + 0.5 * seen));
        } else if let Some(s) = spd {
            spd = Some(s * 1.8); // that pulse didn't show: it heats slower than measured, go longer
        } else {
            probe = (probe * 2.0).min(10.0); // nothing to see: lots of water, probe longer
        }
        water = peak;
    }
    Ok(Some(water))
}


#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Gentle {
    /// "heating" | "settling" | "topping" | "ready" | "failed"
    phase: String,
    note: String,
    target: i64,
    active: bool,
    /// the worker's last reading, so the card doesn't need its own connection while it runs
    temp: Option<i64>,
    heating: bool,
}

struct Run {
    cancel: Arc<AtomicBool>,
    state: Gentle,
    ended: Option<Instant>,
}

static GENTLE: Mutex<Option<Run>> = Mutex::new(None);

fn gentle_update(cancel: &Arc<AtomicBool>, f: impl FnOnce(&mut Gentle)) {
    if let Ok(mut g) = GENTLE.lock() {
        // a replaced run must not overwrite the new one's state
        if let Some(run) = g.as_mut().filter(|r| Arc::ptr_eq(&r.cancel, cancel)) {
            f(&mut run.state);
        }
    }
}

fn gentle_state() -> Option<Gentle> {
    let g = GENTLE.lock().ok()?;
    let run = g.as_ref()?;
    match run.ended {
        Some(at) if at.elapsed() > SHOW_DONE_FOR => None,
        _ => Some(run.state.clone()),
    }
}

/// Cancel the current run, if any. Returns true when one was going.
fn gentle_stop() -> bool {
    let Ok(mut g) = GENTLE.lock() else { return false };
    let was = g.as_ref().is_some_and(|r| r.state.active);
    if let Some(run) = g.take() {
        run.cancel.store(true, Ordering::SeqCst);
    }
    was
}

struct RealKettle {
    dev: Value,
    tuya: Tuya,
    cancel: Arc<AtomicBool>,
}

fn retry<T>(tries: u32, mut f: impl FnMut() -> Result<T, String>) -> Result<T, String> {
    let mut last = String::new();
    for i in 0..tries {
        match f() {
            Ok(v) => return Ok(v),
            Err(e) => last = e,
        }
        std::thread::sleep(Duration::from_millis(400 * (i as u64 + 1)));
    }
    Err(last)
}

impl Heater for RealKettle {
    fn read(&mut self) -> Result<(bool, f64), String> {
        let dps = retry(3, || {
            let _one = KETTLE_LOCK.lock().map_err(|_| "kettle lock poisoned")?;
            self.tuya.call(DP_QUERY, None)
        })?;
        let k = kettle_view(&self.dev, &dps);
        let temp = k.temp.ok_or("the kettle didn't report a temperature")?;
        gentle_update(&self.cancel, |s| {
            s.temp = Some(temp);
            s.heating = k.on;
        });
        Ok((k.on, temp as f64))
    }

    fn switch(&mut self, on: bool) -> Result<(), String> {
        let mut dps = Map::new();
        dps.insert(dp(&self.dev, "start"), json!(on));
        retry(4, || {
            let _one = KETTLE_LOCK.lock().map_err(|_| "kettle lock poisoned")?;
            self.tuya.call(CONTROL, Some(&dps)).map(|_| ())
        })?;
        gentle_update(&self.cancel, |s| s.heating = on);
        Ok(())
    }

    fn nap(&mut self, secs: f64) -> bool {
        let end = Instant::now() + Duration::from_secs_f64(secs);
        while Instant::now() < end {
            if self.cancel.load(Ordering::SeqCst) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        !self.cancel.load(Ordering::SeqCst)
    }

    fn report(&mut self, phase: &str, note: String) {
        gentle_update(&self.cancel, |s| {
            s.phase = phase.into();
            s.note = note;
        });
    }
}

/// Start (or restart) a gentle run toward `target` on its own thread.
fn gentle_start(dev: Value, tuya: Tuya, target: i64) {
    let replacing = gentle_stop();
    let cancel = Arc::new(AtomicBool::new(false));
    if let Ok(mut g) = GENTLE.lock() {
        *g = Some(Run {
            cancel: cancel.clone(),
            state: Gentle { phase: "heating".into(), note: "Starting…".into(), target, active: true, temp: None, heating: false },
            ended: None,
        });
    }
    std::thread::spawn(move || {
        let mut h = RealKettle { dev, tuya, cancel: cancel.clone() };
        let result = gentle(&mut h, target as f64, replacing);
        if cancel.load(Ordering::SeqCst) {
            return; // stopped or replaced: whoever did that owns the heater now
        }
        // finished or failed: the heater ends up off either way
        let off = h.switch(false);
        let (phase, note) = match (result, off) {
            (Ok(Some(w)), Ok(())) => ("ready", format!("Ready · {w:.0}°")),
            (Ok(_), Err(e)) => ("failed", format!("Couldn't switch it off: {e}")),
            (Err(e), _) => ("failed", e),
            (Ok(None), Ok(())) => return,
        };
        if let Ok(mut g) = GENTLE.lock() {
            if let Some(run) = g.as_mut().filter(|r| Arc::ptr_eq(&r.cancel, &cancel)) {
                run.state.phase = phase.into();
                run.state.note = note;
                run.state.active = false;
                run.state.heating = false;
                run.ended = Some(Instant::now());
            }
        }
    });
}

fn dp(dev: &Value, code: &str) -> String {
    dev.pointer(&format!("/dps/{code}")).and_then(Value::as_str).unwrap_or("").to_string()
}

fn kettle_view(dev: &Value, dps: &Map<String, Value>) -> Kettle {
    let int = |code: &str| dps.get(&dp(dev, code)).and_then(Value::as_i64);
    Kettle {
        on: dps.get(&dp(dev, "start")).and_then(Value::as_bool).unwrap_or(false),
        temp: int("temp_current"),
        target: int("temp_set"),
        status: dps.get(&dp(dev, "status")).and_then(Value::as_str).map(String::from),
        min: range(dev).0,
        max: range(dev).1,
        gentle: None,
    }
}

fn control(dev: &Value, tuya: &Tuya, code: &str, value: Value) -> Result<(), String> {
    let mut dps = Map::new();
    dps.insert(dp(dev, code), value);
    let _one = KETTLE_LOCK.lock().map_err(|_| "kettle lock poisoned")?;
    tuya.call(CONTROL, Some(&dps)).map(|_| ())
}

fn fresh(dev: &Value, tuya: &Tuya) -> Result<Kettle, String> {
    // the kettle now and then refuses a connection; one retry hides that from the card
    let dps = retry(2, || {
        let _one = KETTLE_LOCK.lock().map_err(|_| "kettle lock poisoned")?;
        tuya.call(DP_QUERY, None)
    })?;
    let mut k = kettle_view(dev, &dps);
    k.gentle = gentle_state();
    Ok(k)
}

#[tauri::command]
pub async fn kettle_status(app: AppHandle) -> Result<Kettle, String> {
    tauri::async_runtime::spawn_blocking(move || {
        with_kettle(&app, |dev, tuya| {
            // while a gentle run is going its worker reads the kettle every few seconds: reuse that
            if let Some(g) = gentle_state().filter(|g| g.active && g.temp.is_some()) {
                let (min, max) = range(dev);
                return Ok(Kettle { on: g.heating, temp: g.temp, target: Some(g.target), status: None, min, max, gentle: Some(g) });
            }
            fresh(dev, tuya)
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Switch the kettle and/or change its target (clamped to its range); returns the fresh status.
/// "On" below BOIL_FROM starts a gentle run instead of letting the kettle overshoot.
#[tauri::command]
pub async fn kettle_set(app: AppHandle, on: Option<bool>, target: Option<i64>) -> Result<Kettle, String> {
    tauri::async_runtime::spawn_blocking(move || with_kettle(&app, |dev, tuya| {
        let (lo, hi) = range(dev);
        let target = target.map(|t| t.clamp(lo, hi));
        if let Some(t) = target {
            // the kettle's own setpoint: also the backstop that stops it if a gentle run loses it
            control(&dev, &tuya, "temp_set", json!(t))?;
        }
        let running = gentle_state().is_some_and(|g| g.active);
        let heat = |t: i64| -> Result<(), String> {
            if t < BOIL_FROM {
                gentle_start(dev.clone(), tuya.clone(), t);
                Ok(())
            } else {
                gentle_stop();
                control(&dev, &tuya, "start", json!(true))
            }
        };
        match on {
            Some(true) => {
                let t = match target {
                    Some(t) => t,
                    None => fresh(&dev, &tuya)?.target.unwrap_or(hi),
                };
                heat(t)?;
            }
            Some(false) => {
                gentle_stop();
                control(&dev, &tuya, "start", json!(false))?;
            }
            // a new target while a gentle run is going: carry on toward the new one
            None => {
                if let (Some(t), true) = (target, running) {
                    heat(t)?;
                }
            }
        }
        fresh(dev, tuya)
    }))
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tuya() -> Tuya {
        Tuya { id: "bf0000000000000000abcd".into(), addr: "127.0.0.1:6668".parse().unwrap(), key: *b"0123456789abcdef" }
    }

    #[test]
    fn aes_round_trip_pads_to_blocks() {
        let t = tuya();
        for text in ["", "{}", "exactly sixteen!", r#"{"dps":{"1":true,"8":85}}"#] {
            let enc = t.encrypt(text.as_bytes());
            assert_eq!(enc.len() % 16, 0);
            assert!(enc.len() > text.len());
            assert_eq!(t.decrypt(&enc).unwrap(), text.as_bytes());
        }
        assert!(t.decrypt(&[1, 2, 3]).is_none());
    }

    #[test]
    fn frame_layout_and_crc() {
        let f = frame(7, CONTROL, b"abc");
        assert_eq!(&f[0..4], &[0, 0, 0x55, 0xAA]);
        assert_eq!(u32::from_be_bytes(f[4..8].try_into().unwrap()), 7);
        assert_eq!(u32::from_be_bytes(f[8..12].try_into().unwrap()), CONTROL);
        assert_eq!(u32::from_be_bytes(f[12..16].try_into().unwrap()), 3 + 8);
        assert_eq!(&f[16..19], b"abc");
        let crc = u32::from_be_bytes(f[19..23].try_into().unwrap());
        assert_eq!(crc, crc32fast::hash(&f[..19]));
        assert_eq!(&f[23..], &[0, 0, 0xAA, 0x55]);
    }

    #[test]
    fn control_payload_has_the_33_header_and_query_doesnt() {
        let t = tuya();
        let mut dps = Map::new();
        dps.insert("1".into(), json!(true));
        let control = t.payload(Some(&dps));
        assert!(control.starts_with(HEADER_33));
        let body: Value = serde_json::from_slice(&t.decrypt(&control[HEADER_33.len()..]).unwrap()).unwrap();
        assert_eq!(body["dps"]["1"], true);
        let query = t.payload(None);
        assert!(!query.starts_with(b"3.3"));
        let body: Value = serde_json::from_slice(&t.decrypt(&query).unwrap()).unwrap();
        assert_eq!(body["gwId"], t.id);
    }

    /// Talks to the real kettle (read-only). `cargo test --lib live_kettle -- --ignored`
    #[test]
    #[ignore]
    fn live_locate_finds_a_moved_kettle() {
        let p = PathBuf::from(std::env::var("APPDATA").unwrap()).join("com.ahmad.incomeladder/home.json");
        let doc: Value = serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap();
        let mut dev = doc["kettle"].clone();
        let real = dev["ip"].as_str().unwrap().to_string();
        dev["ip"] = json!("192.168.0.47"); // where it used to be
        let found = locate(&Tuya::from(&dev).unwrap()).expect("kettle not found on the LAN");
        println!("found the kettle at {found}");
        assert_eq!(found.to_string(), real);
    }

    #[test]
    #[ignore]
    fn live_kettle_status() {
        let p = PathBuf::from(std::env::var("APPDATA").unwrap()).join("com.ahmad.incomeladder/home.json");
        let doc: Value = serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap();
        let dev = &doc["kettle"];
        let dps = Tuya::from(dev).unwrap().call(DP_QUERY, None).unwrap();
        println!("dps: {}", Value::Object(dps.clone()));
        let k = kettle_view(dev, &dps);
        println!("on={} temp={:?} target={:?} status={:?}", k.on, k.temp, k.target, k.status);
        assert!(k.temp.is_some() && k.target.is_some());
    }

    /// Changes the real kettle's target 95 -> back to what it was (never switches it on).
    /// `cargo test --lib live_kettle_target -- --ignored`
    #[test]
    #[ignore]
    fn live_kettle_target_round_trip() {
        let p = PathBuf::from(std::env::var("APPDATA").unwrap()).join("com.ahmad.incomeladder/home.json");
        let doc: Value = serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap();
        let dev = &doc["kettle"];
        let t = Tuya::from(dev).unwrap();
        let before = kettle_view(dev, &t.call(DP_QUERY, None).unwrap()).target.unwrap();
        let mut dps = Map::new();
        dps.insert(dp(dev, "temp_set"), json!(95));
        println!("control reply: {:?}", t.call(CONTROL, Some(&dps)).unwrap());
        let mid = kettle_view(dev, &t.call(DP_QUERY, None).unwrap());
        dps.insert(dp(dev, "temp_set"), json!(before));
        t.call(CONTROL, Some(&dps)).unwrap();
        let after = kettle_view(dev, &t.call(DP_QUERY, None).unwrap());
        println!("target {before} -> {:?} -> {:?}; on stayed {}", mid.target, after.target, after.on);
        assert_eq!(mid.target, Some(95));
        assert_eq!(after.target, Some(before));
        assert!(!mid.on && !after.on);
    }

    /// The real kettle, as measured on 2026-10-26: the reading follows the water slowly while the
    /// heater is on (time constant 30 s) and faster once it's off (15 s); the plate stores some
    /// heat while on and keeps feeding it to the water for a few seconds after. `rate` is the
    /// water's climb in °C/s (a little water ~2.3, a full kettle ~0.3). The kettle also cuts out
    /// by itself when its reading reaches its setpoint.
    struct Sim {
        water: f64,
        sensor: f64,
        plate: f64,
        on: bool,
        setpoint: f64,
        rate: f64,
        hottest: f64,
        secs: f64,
    }

    impl Sim {
        fn new(start: f64, setpoint: f64, rate: f64) -> Self {
            Sim { water: start, sensor: start, plate: 0.0, on: false, setpoint, rate, hottest: start, secs: 0.0 }
        }
    }

    impl Heater for Sim {
        fn read(&mut self) -> Result<(bool, f64), String> {
            Ok((self.on, self.sensor.round()))
        }
        fn switch(&mut self, on: bool) -> Result<(), String> {
            self.on = on;
            Ok(())
        }
        fn nap(&mut self, secs: f64) -> bool {
            let dt = 0.05;
            let mut left = secs;
            while left > 0.0 {
                if self.on {
                    self.water += self.rate * 0.85 * dt;
                    self.plate = (self.plate + self.rate * 0.15 * dt).min(self.rate * 3.0);
                }
                let from_plate = self.plate * dt / 4.0;
                self.plate -= from_plate;
                self.water = (self.water + from_plate).min(100.0);
                self.water -= (self.water - 25.0) * 0.0004 * dt; // slow cooling
                let tau = if self.on { 30.0 } else { 15.0 };
                self.sensor += (self.water - self.sensor) / tau * dt;
                if self.on && self.sensor.round() >= self.setpoint {
                    self.on = false; // the kettle's own cut-off
                }
                self.hottest = self.hottest.max(self.water);
                self.secs += dt;
                left -= dt;
            }
            true
        }
        fn report(&mut self, _: &str, _: String) {}
    }

    #[test]
    fn sim_matches_the_real_run() {
        // 2026-10-26: a little water at 52°, 20 s of heat. Reading ~60 at switch-off, 84 fifteen
        // seconds later, ~96 after a minute; the water boiled.
        let mut sim = Sim::new(52.0, 100.0, 2.3);
        sim.switch(true).unwrap();
        sim.nap(20.0);
        sim.switch(false).unwrap();
        let at_off = sim.sensor;
        sim.nap(15.0);
        let after_15 = sim.sensor;
        sim.nap(45.0);
        let after_60 = sim.sensor;
        println!("sim: reading {at_off:.0} at switch-off, {after_15:.0} after 15 s, {after_60:.0} after 60 s; hottest water {:.0}", sim.hottest);
        assert!((55.0..=72.0).contains(&at_off), "{at_off}");
        assert!((78.0..=92.0).contains(&after_15), "{after_15}");
        assert!((92.0..=100.0).contains(&after_60), "{after_60}");
        assert!(sim.hottest >= 97.0);
    }

    fn run(start: f64, target: f64, rate: f64) -> Sim {
        let mut sim = Sim::new(start, target, rate);
        let done = gentle(&mut sim, target, false).unwrap().unwrap();
        sim.switch(false).unwrap();
        println!(
            "start {start} target {target} rate {rate}: water {:.1} (reported {done}), hottest {:.1}, took {:.0}s",
            sim.water, sim.hottest, sim.secs
        );
        sim
    }

    #[test]
    fn gentle_lands_near_the_target_without_overshooting() {
        // (start, target, water climb in °C per second of heat)
        let cases = [
            (52.0, 80.0, 2.3), // today's run: a little water
            (25.0, 80.0, 2.3),
            (25.0, 80.0, 0.8), // half full
            (25.0, 70.0, 0.3), // full kettle
            (56.0, 80.0, 0.3),
            (25.0, 60.0, 1.2),
            (75.0, 80.0, 2.3), // nearly there
            (25.0, 90.0, 1.5),
        ];
        for (start, target, rate) in cases {
            let sim = run(start, target, rate);
            assert!((sim.water - target).abs() <= 3.0, "ended at {:.1} for {target}", sim.water);
            assert!(sim.hottest <= target + 3.0, "overshot to {:.1} for {target}", sim.hottest);
        }
    }

    /// 2026-10-27: target changed 80 -> 85 right after the first run's probe. The new run measured
    /// from a reading that hadn't caught up, so its pulses looked far too effective and it crept
    /// along in 1 s pulses that went nowhere. Now it settles first, and a pulse that doesn't show
    /// makes the next one longer.
    #[test]
    fn gentle_copes_with_a_target_change_mid_run() {
        for (settle_first, rate) in [(true, 0.6), (false, 0.6), (true, 2.3), (false, 2.3)] {
            let mut sim = Sim::new(72.0, 85.0, rate);
            sim.switch(true).unwrap();
            sim.nap(1.5); // the first run's probe, still on its way into the reading
            sim.switch(false).unwrap();
            let done = gentle(&mut sim, 85.0, settle_first).unwrap().unwrap();
            println!(
                "target change (settle first {settle_first}, rate {rate}): water {:.1} (reported {done}), hottest {:.1}, took {:.0}s",
                sim.water, sim.hottest, sim.secs
            );
            assert!((sim.water - 85.0).abs() <= 3.0, "ended at {:.1}", sim.water);
            assert!(sim.hottest <= 88.0, "overshot to {:.1}", sim.hottest);
        }
    }

    #[test]
    fn gentle_leaves_hot_enough_water_alone() {
        let sim = run(85.0, 80.0, 2.3);
        assert_eq!(sim.secs, 0.0);
        assert!(!sim.on);
    }

    #[test]
    fn pulse_lengths_are_bounded() {
        assert_eq!(probe_secs(5.0), 1.5);
        assert_eq!(probe_secs(60.0), 4.0);
        assert_eq!(pulse_secs(0.5, 0.4), 1.5);
        assert_eq!(pulse_secs(100.0, 10.0), 60.0);
        assert!((pulse_secs(10.0, 3.0) - 21.0).abs() < 1e-9);
    }

    #[test]
    fn kettle_view_reads_the_mapped_dps() {
        let dev = json!({ "dps": { "start": "1", "temp_current": "2", "temp_set": "8", "status": "15" }, "min": 40, "max": 100 });
        let dps = json!({ "1": false, "2": 65, "8": 100, "15": "standby" });
        let k = kettle_view(&dev, dps.as_object().unwrap());
        assert!(!k.on);
        assert_eq!(k.temp, Some(65));
        assert_eq!(k.target, Some(100));
        assert_eq!(k.status.as_deref(), Some("standby"));
    }
}
