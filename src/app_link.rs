//! Verbindung zu audioMONASTRY (WebSocket, nur 127.0.0.1). Protokoll: docs/PROTOKOLL.md
use crate::kernel_card::push;
use crate::state::*;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};
use tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tungstenite::http::StatusCode;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Error, Message, WebSocket};

pub const MAGIC: u32 = u32::from_le_bytes(*b"MNK1");
pub const HEADER: usize = 16;
const MAX_FRAMES: usize = 8192;
const MAX_CLIENTS: u32 = 8;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Command {
    /// Karte belegen: Modus, Rate und Raum bestimmt die App.
    #[serde(rename_all = "camelCase")]
    Open { version: u32, channels: usize, sample_rate: u32, room: Option<Room> },
    Room { room: Room },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MeterMessage<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    sequence: u64,
    sample_rate: u32,
    frame_length: u32,
    peak: &'a [f32],
    rms: &'a [f32],
    active: Vec<bool>,
    clipped: &'a [bool],
    /// Aussetzer und verlorene Frames seit der letzten Meldung.
    underruns: u64,
    dropped: u64,
    latency_ms: f32,
}

pub fn run(shared: Arc<Shared>, listener: TcpListener) {
    let _ = listener.set_nonblocking(true);
    let clients = Arc::new(AtomicU32::new(0));
    while !shared.quit.load(Relaxed) {
        match listener.accept() {
            Ok((stream, _)) if clients.load(Relaxed) < MAX_CLIENTS => {
                let (shared, clients) = (shared.clone(), clients.clone());
                clients.fetch_add(1, Relaxed);
                std::thread::spawn(move || {
                    if let Err(e) = serve(&shared, stream) {
                        eprintln!("App-Verbindung: {e:#}");
                    }
                    clients.fetch_sub(1, Relaxed);
                });
            }
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(30)),
        }
    }
}

pub fn bind(port: u16) -> std::io::Result<TcpListener> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port))
}

fn host_only(authority: &str) -> &str {
    if let Some(end) = authority.strip_prefix('[').and_then(|r| r.find(']')) {
        return &authority[..end + 2];
    }
    authority.split(':').next().unwrap_or("")
}
fn is_loopback(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

/// Fremde Webseiten dürfen die lokale Karte nicht ansprechen.
fn origin_allowed(origin: &str, allowed: &[String]) -> bool {
    let authority = origin.strip_prefix("http://").or_else(|| origin.strip_prefix("https://"));
    authority.is_some_and(|a| is_loopback(host_only(a))) || allowed.iter().any(|o| o == origin)
}

fn serve(shared: &Arc<Shared>, stream: TcpStream) -> Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut origin = String::new();
    let limit = HEADER + MAX_FRAMES * MAX_CH * 4;
    let config = WebSocketConfig::default().max_message_size(Some(limit)).max_frame_size(Some(limit));
    #[allow(clippy::result_large_err)]
    let check = |req: &Request, res: Response| {
        let head = |k: &str| req.headers().get(k).and_then(|v| v.to_str().ok()).unwrap_or("");
        let deny = |why: &str| {
            let mut r = ErrorResponse::new(Some(why.to_string()));
            *r.status_mut() = StatusCode::FORBIDDEN;
            Err(r)
        };
        if !is_loopback(host_only(head("host"))) {
            return deny("nur lokal"); // DNS-Rebinding
        }
        origin = head("origin").to_string();
        // Ohne Origin: lokales Programm, kein Browser.
        if !origin.is_empty() && !origin_allowed(&origin, &shared.settings().allowed_origins) {
            let mut app = lock(&shared.app);
            if origin.len() <= 200 && !app.denied.contains(&origin) {
                app.pending_origin = Some(origin.clone());
            }
            return deny("Diese Web-Adresse ist im MONK Interface nicht erlaubt");
        }
        Ok(res)
    };
    let mut ws = match tungstenite::accept_hdr_with_config(stream, check, Some(config)) {
        Ok(ws) => ws,
        Err(_) => return Ok(()), // abgelehnt oder kein WebSocket
    };
    ws.get_ref().set_read_timeout(Some(Duration::from_millis(8)))?;
    let mut owner = false;
    let result = talk(shared, &mut ws, &origin, &mut owner);
    if owner {
        {
            let mut app = lock(&shared.app);
            app.connected = false;
            app.origin.clear();
        }
        *lock(&shared.room) = Room::default_for(shared.settings().channels);
    }
    match &result {
        Err(e) => {
            let _ = ws.send(Message::text(json!({"type": "error", "reason": e.to_string()}).to_string()));
            let _ = ws.close(None);
            let _ = ws.flush();
        }
        Ok(()) => {
            let _ = ws.close(None);
        }
    }
    result
}

fn talk(shared: &Arc<Shared>, ws: &mut WebSocket<TcpStream>, origin: &str, owner: &mut bool) -> Result<()> {
    let settings = shared.settings();
    ws.send(Message::text(
        json!({"type": "hello", "version": 1, "device": "MONK Interface", "simulated": true,
            "channelModes": MODES, "sampleRates": RATES, "bus": settings.bus})
        .to_string(),
    ))?;
    let mut epoch = 0u64;
    let mut channels = 0usize;
    let mut next_seq: Option<u32> = None;
    let mut last_meter = 0u64;
    let (mut last_under, mut last_drop) = (0u64, 0u64);
    let opened = Instant::now();
    while !shared.quit.load(Relaxed) {
        match ws.read() {
            Ok(Message::Text(t)) => match serde_json::from_str::<Command>(&t)? {
                Command::Open { version, channels: ch, sample_rate, room } => {
                    if version != 1 {
                        bail!("Protokollversion {version} unbekannt");
                    }
                    if !MODES.contains(&ch) {
                        bail!("{ch} Kanäle nicht möglich, nur 12, 16, 24 oder 32");
                    }
                    if !RATES.contains(&sample_rate) {
                        bail!("{sample_rate} Hz nicht möglich");
                    }
                    if room.as_ref().is_some_and(|r| !r.valid_for(ch)) {
                        bail!("Raumdaten ungültig");
                    }
                    if !*owner {
                        let mut app = lock(&shared.app);
                        if app.connected {
                            bail!("Karte ist bereits von einer anderen App belegt");
                        }
                        app.connected = true;
                        app.pending_origin = None;
                        app.origin = if origin.is_empty() { "lokales Programm".into() } else { origin.into() };
                        *owner = true;
                    }
                    epoch = shared.update(|s| {
                        s.channels = ch;
                        s.rate = sample_rate;
                    });
                    channels = ch;
                    if let Some(r) = room {
                        *lock(&shared.room) = r;
                    }
                    let t0 = Instant::now();
                    while !shared.device_ready(epoch) {
                        if shared.unplugged.load(Relaxed) {
                            bail!("Gerät nicht verfügbar");
                        }
                        if t0.elapsed() > Duration::from_secs(6) || shared.epoch.load(Relaxed) != epoch {
                            bail!("Karte nicht bereit: {}", lock(&shared.device).message);
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    last_under = xruns(shared);
                    last_drop = shared.app_stats.dropped.load(Relaxed);
                    last_meter = lock(&shared.meter).sequence;
                    next_seq = None;
                    let s = shared.settings();
                    ws.send(Message::text(
                        json!({"type": "opened", "channels": ch, "sampleRate": s.rate, "blockFrames": s.quantum, "bus": s.bus})
                            .to_string(),
                    ))?;
                }
                Command::Room { room } => {
                    if channels == 0 || !room.valid_for(channels) {
                        bail!("Raumdaten ungültig");
                    }
                    *lock(&shared.room) = room;
                }
            },
            Ok(Message::Binary(b)) => {
                if channels == 0 {
                    bail!("Audio vor „open“");
                }
                let seq = write_block(shared, epoch, channels, &b)?;
                if let Some(expected) = next_seq {
                    let gap = seq.wrapping_sub(expected);
                    if gap > 0 && gap < 1 << 31 {
                        let frames = (b.len() - HEADER) / 4 / channels;
                        shared.app_stats.dropped.fetch_add(gap as u64 * frames as u64, Relaxed);
                    }
                }
                next_seq = Some(seq.wrapping_add(1));
            }
            Ok(Message::Close(_)) => return Ok(()),
            Ok(_) => {}
            Err(Error::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                if channels == 0 && opened.elapsed() > Duration::from_secs(10) {
                    return Ok(());
                }
            }
            Err(Error::ConnectionClosed | Error::AlreadyClosed) => return Ok(()),
            Err(Error::Io(_)) | Err(Error::Protocol(_)) => return Ok(()), // Browser geschlossen
            Err(e) => return Err(e.into()),
        }
        if channels == 0 {
            continue;
        }
        if shared.epoch.load(Relaxed) != epoch {
            // Abgezogen oder am Gerät umgestellt: ehrlich melden, nie weiterspielen.
            let why = if shared.unplugged.load(Relaxed) { "Gerät wurde abgezogen" } else { "Karte wurde umgestellt" };
            ws.send(Message::text(json!({"type": "device-lost", "reason": why}).to_string()))?;
            return Ok(());
        }
        let m = *lock(&shared.meter);
        if m.sequence != last_meter && m.channels == channels {
            last_meter = m.sequence;
            let (u, d) = (xruns(shared), shared.app_stats.dropped.load(Relaxed));
            let msg = MeterMessage {
                kind: "meter",
                sequence: m.sequence,
                sample_rate: m.rate,
                frame_length: m.frames,
                peak: &m.peak[..channels],
                rms: &m.rms[..channels],
                active: (0..channels).map(|c| m.active(c)).collect(),
                clipped: &m.clip[..channels],
                underruns: u - last_under,
                dropped: d - last_drop,
                latency_ms: shared.app_latency_ms(),
            };
            (last_under, last_drop) = (u, d);
            ws.send(Message::text(serde_json::to_string(&msg)?))?;
        }
    }
    ws.send(Message::text(json!({"type": "device-lost", "reason": "MONK Interface wurde beendet"}).to_string()))?;
    Ok(())
}

/// Echte und simulierte Aussetzer.
fn xruns(shared: &Shared) -> u64 {
    shared.app_stats.underruns.load(Relaxed) + shared.dropouts.load(Relaxed)
}

/// Block: Kopf (Magic, Kanäle, Frames, laufende Nummer), dann planar f32 LE.
fn write_block(shared: &Shared, epoch: u64, channels: usize, b: &[u8]) -> Result<u32> {
    let word = |i: usize| u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
    if b.len() < HEADER || word(0) != MAGIC {
        bail!("Audioblock ungültig");
    }
    let (ch, frames) = (word(1) as usize, word(2) as usize);
    if ch != channels || frames == 0 || frames > MAX_FRAMES || b.len() != HEADER + ch * frames * 4 {
        bail!("Audioblock passt nicht zum Modus");
    }
    let pcm = &b[HEADER..];
    let samples = (0..frames * ch).map(|i| {
        let o = ((i % ch) * frames + i / ch) * 4;
        let v = f32::from_le_bytes(pcm[o..o + 4].try_into().unwrap());
        if v.is_finite() { v } else { 0.0 }
    });
    push(&shared.app_feed, &shared.app_stats, epoch, ch, samples);
    Ok(word(3))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn origins() {
        let allowed = vec!["https://audiomonastry.de".to_string()];
        for ok in ["http://localhost:8080", "http://127.0.0.1:5173", "http://[::1]:3000", "https://audiomonastry.de"] {
            assert!(origin_allowed(ok, &allowed), "{ok}");
        }
        for bad in ["https://evil.example", "http://localhost.evil.example", "https://audiomonastry.de.evil.example", "null", "http://127.0.0.1.evil"] {
            assert!(!origin_allowed(bad, &allowed), "{bad}");
        }
    }
}
