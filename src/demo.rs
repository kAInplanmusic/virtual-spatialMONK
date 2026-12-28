//! Kleine Test-App: verhält sich wie audioMONASTRY, schickt Audio über dieselbe
//! Verbindung und vergleicht die Rückmeldung der Karte mit dem Gesendeten.
use crate::app_link::MAGIC;
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use std::net::TcpStream;
use std::time::{Duration, Instant};
use tungstenite::{Error, Message, WebSocket};

type Ws = WebSocket<TcpStream>;

fn connect(port: u16) -> Result<Ws> {
    let s = TcpStream::connect(("127.0.0.1", port))
        .map_err(|e| anyhow::anyhow!("MONK Interface läuft nicht auf Port {port} ({e})"))?;
    s.set_nodelay(true)?;
    let (ws, _) = tungstenite::client(format!("ws://127.0.0.1:{port}/"), s).map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(ws)
}

fn read_json(ws: &mut Ws) -> Result<Option<Value>> {
    match ws.read() {
        Ok(Message::Text(t)) => {
            let v: Value = serde_json::from_str(&t)?;
            if matches!(v["type"].as_str(), Some("error" | "device-lost")) {
                bail!("Interface meldet: {}", v["reason"].as_str().unwrap_or("?"));
            }
            Ok(Some(v))
        }
        Ok(_) => Ok(None),
        Err(Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn open(port: u16, ch: usize, rate: u32) -> Result<Ws> {
    let mut ws = connect(port)?;
    ws.send(Message::text(json!({"type": "open", "version": 1, "channels": ch, "sampleRate": rate}).to_string()))?;
    loop {
        if let Some(v) = read_json(&mut ws)?
            && v["type"] == "opened"
        {
            ensure!(v["channels"] == ch && v["sampleRate"] == rate, "falsches Format: {v}");
            ws.get_ref().set_read_timeout(Some(Duration::from_millis(4)))?;
            return Ok(ws);
        }
    }
}

/// Schickt `seconds` Audio in Echtzeit; `gain(kanal, sekunde)` liefert den Pegel.
fn stream(ws: &mut Ws, ch: usize, rate: u32, seconds: f64, gain: impl Fn(usize, f64) -> f32, mut on_meter: impl FnMut(f64, &Value)) -> Result<()> {
    let frames = 512usize;
    let total = (seconds * rate as f64) as u64 / frames as u64;
    let start = Instant::now();
    let mut sent = 0u64;
    while sent < total {
        while sent < total && sent * (frames as u64) < (start.elapsed().as_secs_f64() * rate as f64) as u64 {
            let mut b = Vec::with_capacity(16 + ch * frames * 4);
            for w in [MAGIC, ch as u32, frames as u32, sent as u32] {
                b.extend(w.to_le_bytes());
            }
            for c in 0..ch {
                for i in 0..frames {
                    let t = (sent * frames as u64 + i as u64) as f64 / rate as f64;
                    let s = (t * 1000.0 * std::f64::consts::TAU).sin() as f32 * gain(c, t);
                    b.extend(s.to_le_bytes());
                }
            }
            ws.send(Message::binary(b))?;
            sent += 1;
        }
        if let Some(v) = read_json(ws)?
            && v["type"] == "meter"
        {
            on_meter(start.elapsed().as_secs_f64(), &v);
        }
    }
    Ok(())
}

/// Prüft alle vier Modi: jeder Kanal bekommt einen eigenen Pegel und muss
/// genau so – und nur dort – wieder ankommen.
pub fn verify(port: u16, modes: &[usize], rates: &[u32], seconds: f64) -> Result<()> {
    for &rate in rates {
        for &ch in modes {
            let mut ws = open(port, ch, rate)?;
            let level = |c: usize| if c % 5 == 4 { 0.0 } else { 0.02 * (c + 1) as f32 };
            let (mut ok, mut seen, mut under, mut lat, mut worst) = (0, 0, 0, 0.0, 0f64);
            stream(&mut ws, ch, rate, seconds, |c, _| level(c), |t, m| {
                if t < 0.8 {
                    return;
                }
                seen += 1;
                under += m["underruns"].as_u64().unwrap_or(0) + m["dropped"].as_u64().unwrap_or(0);
                lat = m["latencyMs"].as_f64().unwrap_or(0.0);
                let good = (0..ch).all(|c| {
                    let p = m["peak"][c].as_f64().unwrap_or(-1.0);
                    let e = (p - level(c) as f64).abs();
                    worst = worst.max(e);
                    e < 0.0025 && m["active"][c] == (level(c) > 0.0)
                });
                ok += good as u32;
            })?;
            let pass = seen >= 15 && ok == seen && under == 0;
            println!("{} {ch:2} Kanäle {rate:6} Hz · {ok}/{seen} Rückmeldungen richtig · größte Abweichung {worst:.5} · Aussetzer {under} · Verzug {lat:.0} ms",
                if pass { "OK    " } else { "FEHLER" });
            ensure!(pass, "Kanalprüfung fehlgeschlagen");
            let _ = ws.close(None);
            let _ = ws.flush();
            drop(ws);
            std::thread::sleep(Duration::from_millis(80));
        }
    }
    Ok(())
}

/// Klang wandert gleichmäßig durch den Raum (Überblendung zwischen Nachbarn).
pub fn moving(port: u16, ch: usize, rate: u32, seconds: f64) -> Result<()> {
    let mut ws = open(port, ch, rate)?;
    let mut last = -1.0;
    stream(&mut ws, ch, rate, seconds, |c, t| {
        let pos = (t / 6.0 * ch as f64) % ch as f64;
        let d = (pos - c as f64).abs();
        let d = d.min(ch as f64 - d);
        if d < 1.0 { 0.3 * (d * std::f64::consts::FRAC_PI_2).cos() as f32 } else { 0.0 }
    }, |t, m| {
        if t - last >= 1.0 {
            last = t;
            let on: Vec<String> = (0..ch).filter(|c| m["active"][*c] == true).map(|c| (c + 1).to_string()).collect();
            println!("{t:5.1} s · Ausgänge mit Ton: {}", on.join(", "));
        }
    })
}
