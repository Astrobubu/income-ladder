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
    sync::Mutex,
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
    Ok(kettle_view(dev, &dps))
}

#[tauri::command]
pub async fn kettle_status(app: AppHandle) -> Result<Kettle, String> {
    tauri::async_runtime::spawn_blocking(move || {
        with_kettle(&app, fresh)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Switch the kettle and/or change its target (clamped to its range); returns the fresh status.
/// The kettle heats to its own target and stops by itself.
#[tauri::command]
pub async fn kettle_set(app: AppHandle, on: Option<bool>, target: Option<i64>) -> Result<Kettle, String> {
    tauri::async_runtime::spawn_blocking(move || with_kettle(&app, |dev, tuya| {
        let (lo, hi) = range(dev);
        if let Some(t) = target {
            control(dev, tuya, "temp_set", json!(t.clamp(lo, hi)))?;
        }
        if let Some(on) = on {
            control(dev, tuya, "start", json!(on))?;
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
