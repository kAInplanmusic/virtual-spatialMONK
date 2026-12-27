//! MONK Interface – virtuelle Mehrkanal-Soundkarte für spatialMONK.
mod app_link;
mod card;
mod demo;
mod feed;
mod gui;
mod kernel_card;
mod recorder;
mod state;

use anyhow::{Result, bail};
use state::*;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

const HELP: &str = "MONK Interface – virtuelle Soundkarte mit 12/16/24/32 Ausgängen

  monk-interface                     Fenster öffnen
  monk-interface --headless          ohne Fenster laufen
  monk-interface pruefen             Kanalprüfung gegen das laufende Interface
  monk-interface pruefen --alle      … mit allen Abtastraten
  monk-interface pruefen --dauer Sekunden   Dauerlauf mit --modus und --rate
  monk-interface demo [Sekunden]     Klang wandert durch den Raum

Optionen
  --modus 12|16|24|32   --rate Hz   --bits 16|24|32   --puffer Frames
  --bus usb|pcie        --port N    --erlauben https://adresse
  --testton             Testton reihum
";

fn main() -> Result<()> {
    let mut s = Settings::load();
    let (mut headless, mut tone, mut all) = (false, false, false);
    let mut endurance: Option<f64> = None;
    let mut words = vec![];
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut val = || args.next().ok_or_else(|| anyhow::anyhow!("Wert für {a} fehlt"));
        match a.as_str() {
            "-h" | "--help" | "--hilfe" => {
                print!("{HELP}");
                return Ok(());
            }
            "--version" => {
                println!("monk-interface {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--headless" => headless = true,
            "--testton" => tone = true,
            "--alle" => all = true,
            "--dauer" => endurance = Some(val()?.parse::<f64>()?.max(2.0)),
            "--modus" => s.channels = val()?.parse()?,
            "--rate" => s.rate = val()?.parse()?,
            "--bits" => s.bits = val()?.parse()?,
            "--puffer" => s.quantum = val()?.parse()?,
            "--port" => s.port = val()?.parse()?,
            "--erlauben" => {
                let o = val()?;
                s.allowed_origins.push(o);
            }
            "--bus" => {
                s.bus = match val()?.as_str() {
                    "usb" => Bus::Usb,
                    "pcie" => Bus::Pcie,
                    o => bail!("Unbekannter Anschluss: {o}"),
                }
            }
            w if w.starts_with('-') => bail!("Unbekannte Option {w} (siehe --hilfe)"),
            w => words.push(w.to_string()),
        }
    }
    let clean = s.clone().sanitize();
    if clean != s {
        bail!("Diese Kombination gibt es nicht. Modi: {MODES:?}, Raten: {RATES:?}, Bits: {BITS:?}, Puffer {}: {:?}", s.bus.label(), s.bus.quanta());
    }
    match words.first().map(String::as_str) {
        None => {}
        Some("pruefen") => {
            return match endurance {
                Some(secs) => demo::verify(s.port, &[s.channels], &[s.rate], secs),
                None => demo::verify(s.port, &MODES, if all { &RATES } else { &[48_000] }, 1.6),
            };
        }
        Some("demo") => {
            let secs = words.get(1).map(|w| w.parse()).transpose()?.unwrap_or(30.0);
            return demo::moving(s.port, s.channels, s.rate, secs);
        }
        Some(o) => bail!("Unbekannter Befehl {o} (siehe --hilfe)"),
    }

    let listener = match app_link::bind(s.port) {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => bail!("Port {} ist belegt – läuft MONK Interface schon?", s.port),
        Err(e) => return Err(e.into()),
    };
    let shared = Arc::new(Shared::new(s));
    shared.tone.store(tone, Relaxed);
    let mut threads = vec![];
    {
        let sh = shared.clone();
        threads.push(std::thread::spawn(move || card::run(sh)));
        let sh = shared.clone();
        threads.push(std::thread::spawn(move || kernel_card::run(sh)));
        let sh = shared.clone();
        threads.push(std::thread::spawn(move || app_link::run(sh, listener)));
    }
    let result = if headless { run_headless(&shared) } else { gui::run(shared.clone()) };
    shared.quit.store(true, Relaxed);
    for t in threads {
        let _ = t.join();
    }
    result
}

fn run_headless(shared: &Shared) -> Result<()> {
    let mut last = String::new();
    loop {
        let (d, s) = (lock(&shared.device).clone(), shared.settings());
        let line = format!("{} · {} Kanäle · {} Hz · {} Frames · {}", if d.online { "ONLINE" } else { "OFFLINE" }, s.channels, s.rate, s.quantum, d.message);
        if line != last {
            println!("{line}");
            last = line;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}
